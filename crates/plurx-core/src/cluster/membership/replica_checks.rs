//! Runs the replica content check (docs/cluster/REPLICA-CONTENT-CHECK.md):
//! the leader starts one a day, and every node digests its own database at
//! the check's log entry and stores the result.

use super::*;
use crate::cluster::replica_check::{
    digest_replica, latest_report, ReplicaCheckState, ReplicaMember, ScanError, ScanLimits,
    StoredCheck, StoredResult,
};

/// An insert here makes every node pin its database (Hiqlite patch 43).
pub(crate) const REPLICA_CHECK_TABLE: &str = "cluster_replica_checks";

const TICK: Duration = Duration::from_secs(5 * 60);
/// A store call that hangs must not keep a pinned database waiting.
const ADVANCE_TIMEOUT: Duration = Duration::from_secs(60);
const INTERVAL_MS: i64 = 24 * 60 * 60 * 1000;
/// After a check some node did not answer.
const RETRY_INTERVAL_MS: i64 = 6 * 60 * 60 * 1000;
const STORE_ATTEMPTS: u32 = 3;
const STORE_RETRY: Duration = Duration::from_secs(10);

/// Starts a check unless one started within `$3` milliseconds. A start time in
/// the future comes from a clock that was wrong, and does not hold it back.
const START_SQL: &str = "INSERT INTO cluster_replica_checks (id, requested_at_ms, asked_json) \
     SELECT COALESCE(MAX(id), 0) + 1, $1, $2 FROM cluster_replica_checks \
     HAVING COALESCE(MAX(requested_at_ms), 0) <= $1 - $3 OR MAX(requested_at_ms) > $1";
/// Keeps the newest three checks, and any older one that holds a node's last
/// answer: a finding must outlive the node's silence. Sixty checks at most, so
/// that removed nodes do not keep theirs for good.
const PRUNE_RESULTS_SQL: &str = "DELETE FROM cluster_replica_check_results \
     WHERE check_id <= (SELECT MAX(id) FROM cluster_replica_checks) - 60 \
        OR (check_id <= (SELECT MAX(id) FROM cluster_replica_checks) - 3 \
            AND check_id NOT IN (SELECT MAX(check_id) FROM cluster_replica_check_results \
                                 GROUP BY node_id))";
const PRUNE_CHECKS_SQL: &str = "DELETE FROM cluster_replica_checks \
     WHERE id <= (SELECT MAX(id) FROM cluster_replica_checks) - 3 \
       AND id NOT IN (SELECT check_id FROM cluster_replica_check_results)";
const STORE_RESULT_SQL: &str = "INSERT INTO cluster_replica_check_results \
     (check_id, node_id, applied_index, tables_json) \
     SELECT id, $1, $2, $3 FROM cluster_replica_checks WHERE id = $4 \
     ON CONFLICT(check_id, node_id) DO UPDATE SET \
         applied_index = excluded.applied_index, tables_json = excluded.tables_json";

/// One check, or one of its results without the digests.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CheckRow {
    id: i64,
    requested_at_ms: i64,
    asked_json: String,
    node_id: Option<String>,
    applied_index: Option<i64>,
}

impl From<&mut hiqlite::Row<'_>> for CheckRow {
    fn from(row: &mut hiqlite::Row<'_>) -> Self {
        Self {
            id: row.get("id"),
            requested_at_ms: row.get("requested_at_ms"),
            asked_json: row.get("asked_json"),
            node_id: row.get("node_id"),
            applied_index: row.get("applied_index"),
        }
    }
}

struct ResultRow {
    check_id: i64,
    node_id: String,
    applied_index: i64,
    tables_json: String,
}

impl From<&mut hiqlite::Row<'_>> for ResultRow {
    fn from(row: &mut hiqlite::Row<'_>) -> Self {
        Self {
            check_id: row.get("check_id"),
            node_id: row.get("node_id"),
            applied_index: row.get("applied_index"),
            tables_json: row.get("tables_json"),
        }
    }
}

/// The stored checks as this node last read them.
#[derive(Default)]
pub(super) struct ReplicaCheckCache {
    seen: Vec<CheckRow>,
    checks: Arc<Vec<StoredCheck>>,
}

impl MembershipManager {
    /// The stored checks, from this node's last look. Performs no read.
    #[must_use]
    pub fn last_read_replica_checks(&self) -> Arc<Vec<StoredCheck>> {
        self.inner
            .as_deref()
            .map_or_else(Default::default, |inner| {
                Arc::clone(
                    &inner
                        .replica_checks
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .checks,
                )
            })
    }

    /// Answer every check, and start one a day while this node leads.
    pub async fn replica_check_loop(self) {
        let Some(cuts) = self
            .inner
            .as_deref()
            .and_then(|inner| inner.client.local_applied_cuts())
        else {
            return;
        };
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + TICK, TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                cut = cuts.recv() => match cut {
                    Some(cut) => {
                        if let Err(error) = self.answer_replica_check(cut).await {
                            tracing::warn!(%error, "this node could not answer the replica content check");
                        }
                    }
                    None => return,
                },
                _ = tick.tick() => {
                    match tokio::time::timeout(ADVANCE_TIMEOUT, self.advance_replica_checks()).await {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => {
                            tracing::warn!(code = error.code(), "could not advance the replica content check");
                        }
                        Err(_) => tracing::warn!("advancing the replica content check timed out"),
                    }
                }
            }
        }
    }

    async fn advance_replica_checks(&self) -> Result<(), MembershipError> {
        self.refresh_replica_checks().await?;
        let inner = self.replicated_inner()?;
        if inner.client.metrics_db().await?.current_leader != Some(inner.identity.raft_id) {
            return Ok(());
        }
        let status = self.status().await?;
        let members = status
            .nodes
            .iter()
            .map(|node| ReplicaMember {
                node_id: &node.node_id,
                is_voter: node.is_voter,
                reachable: node.reachable,
            })
            .collect::<Vec<_>>();
        if members.len() < 2 {
            return Ok(());
        }
        let checks = self.last_read_replica_checks();
        let newest = checks.iter().max_by_key(|check| check.id).cloned();
        let incomplete = newest
            .and_then(|check| latest_report(&[check], &members, unix_ms().ok()?))
            .is_some_and(|report| report.state == ReplicaCheckState::Incomplete);
        self.start_replica_check(if incomplete {
            RETRY_INTERVAL_MS
        } else {
            INTERVAL_MS
        })
        .await
    }

    /// Start a check unless one started within `interval_ms`.
    pub async fn start_replica_check(&self, interval_ms: i64) -> Result<(), MembershipError> {
        let now = unix_ms()?;
        // Read first: this runs every few minutes, and a write that changes
        // nothing still costs every node a log entry.
        let recent = self
            .last_read_replica_checks()
            .iter()
            .any(|check| (0..interval_ms).contains(&now.saturating_sub(check.requested_at_ms)));
        if recent {
            return Ok(());
        }
        let inner = self.replicated_inner()?;
        let asked = self
            .status()
            .await?
            .nodes
            .into_iter()
            .map(|node| node.node_id)
            .collect::<BTreeSet<_>>();
        let asked = serde_json::to_string(&asked)
            .map_err(|error| MembershipError::Internal(error.to_string()))?;
        inner
            .client
            .txn(
                "start_replica_check",
                [
                    (START_SQL, params!(now, asked.as_str(), interval_ms)),
                    (PRUNE_RESULTS_SQL, params!()),
                    (PRUNE_CHECKS_SQL, params!()),
                ],
            )
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        Ok(())
    }

    /// Re-read the stored checks. The digests are fetched only when a check
    /// or an answer was added. The reads go through the leader: this node's
    /// own replica may be the one that differs.
    pub async fn refresh_replica_checks(&self) -> Result<(), MembershipError> {
        let inner = self.replicated_inner()?;
        let seen = inner
            .client
            .query_consistent_map::<CheckRow, _>(
                "refresh_replica_checks",
                "SELECT c.id, c.requested_at_ms, c.asked_json, r.node_id, r.applied_index \
                 FROM cluster_replica_checks c \
                 LEFT JOIN cluster_replica_check_results r ON r.check_id = c.id \
                 ORDER BY c.id, r.node_id",
                params!(),
            )
            .await?;
        let unchanged = |cache: &ReplicaCheckCache| cache.seen == seen;
        if unchanged(
            &inner
                .replica_checks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        ) {
            return Ok(());
        }
        let mut checks = BTreeMap::<i64, StoredCheck>::new();
        for row in &seen {
            checks.entry(row.id).or_insert_with(|| StoredCheck {
                id: row.id,
                requested_at_ms: row.requested_at_ms,
                asked: serde_json::from_str(&row.asked_json).unwrap_or_default(),
                results: BTreeMap::new(),
            });
        }
        let results = inner
            .client
            .query_consistent_map::<ResultRow, _>(
                "refresh_replica_checks",
                "SELECT check_id, node_id, applied_index, tables_json \
                 FROM cluster_replica_check_results",
                params!(),
            )
            .await?;
        for row in results {
            let (Some(check), Ok(applied_index), Ok(tables)) = (
                checks.get_mut(&row.check_id),
                u64::try_from(row.applied_index),
                serde_json::from_str(&row.tables_json),
            ) else {
                tracing::warn!(node_id = row.node_id, "unreadable replica check result");
                continue;
            };
            check.results.insert(
                row.node_id,
                StoredResult {
                    applied_index,
                    tables,
                },
            );
        }
        *inner
            .replica_checks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = ReplicaCheckCache {
            seen,
            checks: Arc::new(checks.into_values().collect()),
        };
        Ok(())
    }

    async fn answer_replica_check(&self, cut: hiqlite::AppliedCut) -> Result<(), MembershipError> {
        let inner = self.replicated_inner()?;
        let started = Instant::now();
        let root = inner.storage_root.clone();
        let (check_id, applied_index, tables) = tokio::task::spawn_blocking(move || {
            let check_id: i64 = cut.reader().query_row(
                "SELECT MAX(id) FROM cluster_replica_checks",
                [],
                |row| row.get(0),
            )?;
            let tables = digest_replica(cut.reader(), ScanLimits::PRODUCTION, &|| {
                if cut.stopped() {
                    Some(ScanError::Stopped)
                } else {
                    available_storage_headroom_bytes(&root)
                        .is_some_and(|free| free < MIN_VOTER_STORAGE_HEADROOM_BYTES)
                        .then_some(ScanError::DiskSpace)
                }
            })?;
            Ok::<_, ScanError>((check_id, cut.applied_index, tables))
        })
        .await
        .map_err(|error| MembershipError::Internal(error.to_string()))?
        .map_err(|error| MembershipError::Internal(error.to_string()))?;
        tracing::info!(
            check_id,
            applied_index,
            tables = tables.len(),
            elapsed_ms = started.elapsed().as_millis(),
            "read this node's database for the replica content check"
        );
        let tables = serde_json::to_string(&tables)
            .map_err(|error| MembershipError::Internal(error.to_string()))?;
        let applied_index = i64::try_from(applied_index)
            .map_err(|_| MembershipError::Internal("applied index overflow".to_owned()))?;
        let mut attempt = 1;
        loop {
            let stored = inner
                .client
                .execute(
                    "answer_replica_check",
                    STORE_RESULT_SQL,
                    params!(
                        inner.identity.node_id.as_str(),
                        applied_index,
                        tables.as_str(),
                        check_id
                    ),
                )
                .await;
            match stored {
                Ok(_) => return Ok(()),
                Err(error) if attempt >= STORE_ATTEMPTS => return Err(error.into()),
                Err(_) => tokio::time::sleep(STORE_RETRY).await,
            }
            attempt += 1;
        }
    }
}

#[cfg(test)]
mod tests;
