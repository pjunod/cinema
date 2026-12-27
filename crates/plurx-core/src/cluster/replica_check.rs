//! Finds a node whose replicated database holds different rows.
//!
//! Every node digests its tables at one log entry, and the digests are
//! compared here. `membership/replica_checks.rs` runs the checks;
//! docs/cluster/REPLICA-CONTENT-CHECK.md explains the design.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use rusqlite::types::ValueRef;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// How long a check may wait for its nodes before it counts as incomplete.
/// Longer than one scan's [`ScanLimits::PRODUCTION`] deadline.
pub const SETTLE_MS: i64 = 60 * 60 * 1000;

/// Tables a warning names before it only counts the rest.
const NAMED_TABLES: usize = 8;

/// A table's row count and content digest. Row order does not change it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TableDigest(pub u64, pub String);

pub type ReplicaDigest = BTreeMap<String, TableDigest>;

/// What one scan may cost the node it runs on.
#[derive(Clone, Copy, Debug)]
pub struct ScanLimits {
    pub work: Duration,
    pub rest: Duration,
    pub deadline: Duration,
    /// The scan's read transaction keeps SQLite from reusing the WAL, so the
    /// file grows by whatever is written meanwhile.
    pub wal_growth_bytes: u64,
}

impl ScanLimits {
    pub const PRODUCTION: Self = Self {
        work: Duration::from_millis(20),
        rest: Duration::from_millis(80),
        deadline: Duration::from_secs(15 * 60),
        wal_growth_bytes: 512 * 1024 * 1024,
    };
}

#[derive(Debug, thiserror::Error)]
pub enum ScanError {
    #[error("the database is being replaced or closed")]
    Stopped,
    #[error("the scan reached its time limit")]
    Deadline,
    #[error("this node's disk is nearly full")]
    DiskSpace,
    #[error("the write-ahead log grew past the scan's limit")]
    WalGrowth,
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
}

struct Pace<'a> {
    limits: ScanLimits,
    interrupted: &'a dyn Fn() -> Option<ScanError>,
    started: Instant,
    slice: Instant,
    wal: Option<std::path::PathBuf>,
    wal_at_start: u64,
}

impl<'a> Pace<'a> {
    fn new(
        reader: &rusqlite::Connection,
        limits: ScanLimits,
        interrupted: &'a dyn Fn() -> Option<ScanError>,
    ) -> Self {
        let mut pace = Self {
            limits,
            interrupted,
            started: Instant::now(),
            slice: Instant::now(),
            wal: reader.path().map(|path| format!("{path}-wal").into()),
            wal_at_start: 0,
        };
        pace.wal_at_start = pace.wal_bytes();
        pace
    }

    fn wal_bytes(&self) -> u64 {
        self.wal
            .as_deref()
            .and_then(|path| std::fs::metadata(path).ok())
            .map_or(0, |metadata| metadata.len())
    }

    /// Called per row: rests after each slice of work, and gives up at a limit.
    fn step(&mut self) -> Result<(), ScanError> {
        if self.slice.elapsed() < self.limits.work {
            return Ok(());
        }
        std::thread::sleep(self.limits.rest);
        if let Some(reason) = (self.interrupted)() {
            return Err(reason);
        }
        if self.started.elapsed() >= self.limits.deadline {
            return Err(ScanError::Deadline);
        }
        if self.wal_bytes().saturating_sub(self.wal_at_start) > self.limits.wal_growth_bytes {
            return Err(ScanError::WalGrowth);
        }
        self.slice = Instant::now();
        Ok(())
    }
}

/// The statement whose rows stand for `table`, or `None` when the table is
/// local by design. `kind` is `pragma_table_list`'s type.
fn compared_rows(table: &str, kind: &str) -> Option<String> {
    let local = match kind {
        "table" => table == "_metadata" || table.starts_with("sqlite_stat"),
        // Full-text index storage depends on the SQLite build. The documents
        // it indexes are compared through the other shadow tables.
        "shadow" => table.ends_with("_data") || table.ends_with("_idx"),
        // Views and virtual tables store nothing themselves.
        _ => true,
    };
    if local {
        return None;
    }
    Some(match table {
        "sqlite_schema" => "SELECT type, name, tbl_name, sql FROM sqlite_schema \
             WHERE name NOT GLOB 'sqlite_stat*'"
            .to_owned(),
        // `ts` is each node's own clock.
        "_migrations" => "SELECT id, name, hash FROM _migrations".to_owned(),
        // Its third column counts index flushes, which is index layout too.
        _ if kind == "shadow" && table.ends_with("_docsize") => {
            format!("SELECT id, sz FROM \"{}\"", table.replace('"', "\"\""))
        }
        _ => format!("SELECT * FROM \"{}\"", table.replace('"', "\"\"")),
    })
}

/// Digest every replicated table `reader` can see. `reader` must hold one
/// read transaction, so that all tables are read at the same entry.
/// `interrupted` is asked before the first row and at every rest.
pub fn digest_replica(
    reader: &rusqlite::Connection,
    limits: ScanLimits,
    interrupted: &dyn Fn() -> Option<ScanError>,
) -> Result<ReplicaDigest, ScanError> {
    if let Some(reason) = interrupted() {
        return Err(reason);
    }
    let mut pace = Pace::new(reader, limits, interrupted);
    let tables = reader
        .prepare("SELECT name, type FROM pragma_table_list WHERE schema = 'main'")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<Vec<(String, String)>, _>>()?;
    let mut digests = ReplicaDigest::new();
    for (table, kind) in tables {
        if let Some(sql) = compared_rows(&table, &kind) {
            let digest = digest_rows(reader, &sql, &mut pace)?;
            digests.insert(table, digest);
        }
    }
    Ok(digests)
}

fn digest_rows(
    reader: &rusqlite::Connection,
    sql: &str,
    pace: &mut Pace<'_>,
) -> Result<TableDigest, ScanError> {
    let mut statement = reader.prepare(sql)?;
    let columns = statement.column_count();
    let mut rows = statement.query([])?;
    let (mut count, mut sum) = (0_u64, 0_u128);
    while let Some(row) = rows.next()? {
        let mut hash = Sha256::new();
        for column in 0..columns {
            // Type, then length where the value has one, so that no two
            // different rows feed the hash the same bytes.
            match row.get_ref(column)? {
                ValueRef::Null => hash.update([0]),
                ValueRef::Integer(value) => {
                    hash.update([1]);
                    hash.update(value.to_le_bytes());
                }
                ValueRef::Real(value) => {
                    hash.update([2]);
                    hash.update(value.to_bits().to_le_bytes());
                }
                ValueRef::Text(value) => {
                    hash.update([3]);
                    hash.update((value.len() as u64).to_le_bytes());
                    hash.update(value);
                }
                ValueRef::Blob(value) => {
                    hash.update([4]);
                    hash.update((value.len() as u64).to_le_bytes());
                    hash.update(value);
                }
            }
        }
        let mut head = [0; 16];
        head.copy_from_slice(&hash.finalize()[..16]);
        // A sum, unlike an exclusive or, keeps two equal rows from cancelling.
        sum = sum.wrapping_add(u128::from_le_bytes(head));
        count += 1;
        pace.step()?;
    }
    Ok(TableDigest(count, format!("{sum:032x}")))
}

/// One node's stored answer to a check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredResult {
    pub applied_index: u64,
    pub tables: ReplicaDigest,
}

/// One check and the answers it has so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredCheck {
    pub id: i64,
    pub requested_at_ms: i64,
    /// The members when the check started. A later one was never asked.
    pub asked: BTreeSet<String>,
    pub results: BTreeMap<String, StoredResult>,
}

/// A committed member the check should hear from.
#[derive(Clone, Copy, Debug)]
pub struct ReplicaMember<'a> {
    pub node_id: &'a str,
    pub is_voter: bool,
    pub reachable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplicaCheckState {
    /// Nodes are still reading; nothing is compared yet.
    Running,
    /// Every reachable node was compared.
    Complete,
    /// A reachable node did not answer in time, or too few voters answered
    /// to compare anything.
    Incomplete,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplicaTableMismatch {
    pub table: String,
    /// `None`: this node has no such table.
    pub rows: Option<u64>,
    /// `None`: the voters' majority has no such table.
    pub expected_rows: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplicaMismatch {
    pub node_id: String,
    /// The check that found it. Older than the report's own check when this
    /// node has not answered since.
    pub check_id: i64,
    pub tables: Vec<ReplicaTableMismatch>,
}

impl ReplicaMismatch {
    /// One sentence naming the first tables and counting the rest.
    #[must_use]
    pub fn summary(&self) -> String {
        let mut named = self
            .tables
            .iter()
            .take(NAMED_TABLES)
            .map(|table| match (table.rows, table.expected_rows) {
                (Some(rows), Some(expected)) if rows == expected => {
                    format!("{} ({rows} rows, different content)", table.table)
                }
                (Some(rows), Some(expected)) => {
                    format!("{} ({rows} rows, expected {expected})", table.table)
                }
                (None, _) => format!("{} (missing)", table.table),
                (_, None) => format!("{} (unexpected table)", table.table),
            })
            .collect::<Vec<_>>()
            .join(", ");
        if self.tables.len() > NAMED_TABLES {
            named.push_str(&format!(", and {} more", self.tables.len() - NAMED_TABLES));
        }
        format!(
            "this node's database differs from most voters in {} table{}: {named}",
            self.tables.len(),
            if self.tables.len() == 1 { "" } else { "s" },
        )
    }
}

/// What the latest settled check found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplicaCheckReport {
    pub check_id: i64,
    pub requested_at_ms: i64,
    pub state: ReplicaCheckState,
    /// The log index every compared database was read at.
    pub applied_index: Option<u64>,
    pub compared_nodes: Vec<String>,
    /// Reachable nodes without a comparable answer.
    pub missing_nodes: Vec<String>,
    pub mismatches: Vec<ReplicaMismatch>,
    /// Tables on which no value is held by more than half of the voters.
    pub undecided_tables: Vec<String>,
}

/// The newest settled check, or the running one when no check has settled.
#[must_use]
pub fn latest_report(
    checks: &[StoredCheck],
    members: &[ReplicaMember<'_>],
    now_ms: i64,
) -> Option<ReplicaCheckReport> {
    let mut checks = checks.iter().collect::<Vec<_>>();
    checks.sort_by_key(|check| std::cmp::Reverse(check.id));
    let mut reports = checks
        .iter()
        .map(|check| report(check, members, now_ms))
        .collect::<Vec<_>>();
    let latest = reports
        .iter()
        .position(|report| report.state != ReplicaCheckState::Running)
        .unwrap_or(0);
    if latest >= reports.len() {
        return None;
    }
    let older = reports.split_off(latest + 1);
    let mut report = reports.pop()?;
    // A node that stopped answering keeps what was last found on it.
    for member in members {
        let compared = |report: &ReplicaCheckReport| {
            report.compared_nodes.iter().any(|id| id == member.node_id)
        };
        if !compared(&report) {
            let last = older.iter().find(|older| compared(older));
            report.mismatches.extend(
                last.into_iter()
                    .flat_map(|older| &older.mismatches)
                    .filter(|mismatch| mismatch.node_id == member.node_id)
                    .cloned(),
            );
        }
    }
    Some(report)
}

fn report(check: &StoredCheck, members: &[ReplicaMember<'_>], now_ms: i64) -> ReplicaCheckReport {
    let answers = members
        .iter()
        .filter_map(|member| Some((member, check.results.get(member.node_id)?)))
        .collect::<Vec<_>>();
    // Every node applies the check's entry at one index. An answer with
    // another index read a different moment, so it is no answer.
    let mut indexes = BTreeMap::<u64, usize>::new();
    for (member, result) in &answers {
        if member.is_voter {
            *indexes.entry(result.applied_index).or_default() += 1;
        }
    }
    let applied_index = indexes
        .into_iter()
        .max_by_key(|(index, voters)| (*voters, *index))
        .map(|(index, _)| index);
    let mut compared = answers
        .into_iter()
        .filter(|(_, result)| Some(result.applied_index) == applied_index)
        .collect::<Vec<_>>();
    // Fewer than most of all voters cannot say which rows are right.
    let voters = members.iter().filter(|member| member.is_voter).count();
    if compared
        .iter()
        .filter(|(member, _)| member.is_voter)
        .count()
        * 2
        <= voters
    {
        compared.clear();
    }
    let compared_nodes = compared
        .iter()
        .map(|(member, _)| member.node_id.to_owned())
        .collect::<Vec<_>>();
    let missing_nodes = members
        .iter()
        .filter(|member| {
            member.reachable
                && check.asked.contains(member.node_id)
                && !compared_nodes.iter().any(|node| node == member.node_id)
        })
        .map(|member| member.node_id.to_owned())
        .collect::<Vec<_>>();
    let state = if missing_nodes.is_empty() && compared_nodes.len() > 1 {
        ReplicaCheckState::Complete
    } else if now_ms.abs_diff(check.requested_at_ms) < SETTLE_MS.unsigned_abs() {
        // Either side: the node that started it may have a faster clock.
        ReplicaCheckState::Running
    } else {
        ReplicaCheckState::Incomplete
    };
    let mut report = ReplicaCheckReport {
        check_id: check.id,
        requested_at_ms: check.requested_at_ms,
        state,
        applied_index,
        compared_nodes,
        missing_nodes,
        mismatches: Vec::new(),
        undecided_tables: Vec::new(),
    };
    if state != ReplicaCheckState::Running {
        compare(&compared, voters, &mut report);
    }
    report
}

/// `voters` counts every committed voter, whether it answered or not.
fn compare(
    compared: &[(&ReplicaMember<'_>, &StoredResult)],
    voters: usize,
    report: &mut ReplicaCheckReport,
) {
    let answered = compared
        .iter()
        .filter(|(member, _)| member.is_voter)
        .map(|(_, result)| *result)
        .collect::<Vec<_>>();
    let tables = compared
        .iter()
        .flat_map(|(_, result)| result.tables.keys())
        .collect::<BTreeSet<_>>();
    let mut mismatches = BTreeMap::<&str, Vec<ReplicaTableMismatch>>::new();
    for table in tables {
        // `None` is a value too: a missing table has to match a missing table.
        let mut held = BTreeMap::<Option<&TableDigest>, usize>::new();
        for voter in &answered {
            *held.entry(voter.tables.get(table)).or_default() += 1;
        }
        let Some((expected, _)) = held.into_iter().find(|(_, holders)| holders * 2 > voters) else {
            report.undecided_tables.push(table.clone());
            continue;
        };
        for (member, result) in compared {
            let actual = result.tables.get(table);
            if actual != expected {
                mismatches
                    .entry(member.node_id)
                    .or_default()
                    .push(ReplicaTableMismatch {
                        table: table.clone(),
                        rows: actual.map(|digest| digest.0),
                        expected_rows: expected.map(|digest| digest.0),
                    });
            }
        }
    }
    report.mismatches = mismatches
        .into_iter()
        .map(|(node_id, tables)| ReplicaMismatch {
            node_id: node_id.to_owned(),
            check_id: report.check_id,
            tables,
        })
        .collect();
}

#[cfg(test)]
mod tests;
