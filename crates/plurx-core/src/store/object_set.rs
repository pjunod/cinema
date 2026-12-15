//! A versioned set of replicated schema objects: additive columns, then
//! tables, indexes and triggers installed as one unit under a version marker.
//!
//! The watch signals (`watch_signal.rs`) introduced the shape and binge plans
//! (`binge.rs`) reuse it. The replicated install reads the committed columns,
//! object text and marker, plans what brings them to the set, and runs the
//! plan after the set's guard in one transaction:
//!
//! - Installed version lower than the set's: a missing object is created, and
//!   an index or trigger whose text differs is dropped and created again in
//!   the same transaction (the fragment-publication precedent), then the
//!   marker is raised.
//! - The same version: only a missing object is created.
//! - Higher: nothing. In a rolling upgrade or a rollback an older node that
//!   restarts must not reinstall its older bodies over the newer ones for the
//!   whole cluster, so it leaves them alone and keeps running.
//!
//! A table holds state and is never replaced; one of another shape is
//! refused. The guard fails the transaction, by the marker's own
//! `CHECK (singleton = 1)`, when a newer set was installed after the version
//! that chose the plan was read.

use crate::error::StoreError;

/// One versioned object set. Every statement is idempotent and replayable on
/// every voter (no bound parameters, no leader-only values).
pub(crate) struct ObjectSet {
    /// What the set is called in errors and logs.
    pub(crate) label: &'static str,
    /// `(table, column, ALTER TABLE ... ADD COLUMN ...)`, added when missing.
    pub(crate) columns: &'static [(&'static str, &'static str, &'static str)],
    /// Which of [`columns`](Self::columns) exist, as `name` = `table.column`.
    pub(crate) column_present_sql: &'static str,
    /// `(column, statement)`: run in the transaction that adds that column.
    pub(crate) backfill: Option<(&'static str, &'static str)>,
    /// `(name, kind, CREATE ... IF NOT EXISTS ...)` in install order.
    pub(crate) objects: &'static [(&'static str, &'static str, &'static str)],
    /// The version of [`objects`](Self::objects) as one unit.
    pub(crate) version: i64,
    /// The statements every install transaction starts with: the marker
    /// table and the version guard.
    pub(crate) guard: &'static [&'static str],
    /// Raises the marker to [`version`](Self::version), never lowers it.
    pub(crate) marker_set: &'static str,
    /// The marker table's name in [`shape_sql`](Self::shape_sql).
    pub(crate) marker_name: &'static str,
    /// The installed version, as `count`.
    pub(crate) version_sql: &'static str,
    /// `(name, sql)` of every object and of the marker table.
    pub(crate) shape_sql: &'static str,
}

/// An object's text as `sqlite_master` keeps it: SQLite drops `IF NOT EXISTS`
/// and the spacing is not significant.
pub(crate) fn canonical(sql: &str) -> String {
    sql.trim()
        .trim_end_matches(';')
        .replacen(" IF NOT EXISTS ", " ", 1)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl ObjectSet {
    /// What brings the installed objects to this set, given `(name, sql)` for
    /// those present and the installed version (`0` without a marker), or
    /// `None` when a newer release installed a newer set. A non-empty plan
    /// runs after [`guard`](Self::guard) in one transaction.
    pub(crate) fn plan(
        &self,
        present: &[(String, String)],
        installed_version: i64,
    ) -> Result<Option<Vec<String>>, StoreError> {
        if installed_version > self.version {
            return Ok(None);
        }
        let replace = installed_version < self.version;
        let mut plan = Vec::new();
        for (name, kind, sql) in self.objects {
            match present.iter().find(|(found, _)| found == name) {
                Some((_, installed)) if canonical(installed) == canonical(sql) => {}
                Some(_) if *kind == "TABLE" => {
                    return Err(StoreError::Migration(format!(
                        "{} table {name} has an unexpected shape",
                        self.label
                    )));
                }
                Some(_) if replace => {
                    plan.push(format!("DROP {kind} {name}"));
                    plan.push((*sql).to_owned());
                }
                Some(_) => {}
                None => plan.push((*sql).to_owned()),
            }
        }
        if replace {
            plan.push(self.marker_set.to_owned());
        }
        Ok(Some(plan))
    }
}
