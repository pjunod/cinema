//! The replication status an operator reads, for either backend.
//!
//! A plain value with no replication mechanism, so a standalone build can
//! answer "single node" with the same type a clustered one answers with.
//! `cluster::migration::status` re-exports it for cluster code.

use serde::{Deserialize, Serialize};

/// The durable backend serving this daemon process.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplicationBackend {
    Sqlite,
    Replicated,
}

/// The conclusion an operator should act on, not a raw Raft server state.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplicationHealth {
    /// SQLite has no replication peer and must not be labelled "synced".
    SingleNode,
    InSync,
    Degraded,
}

/// Safe, user-visible watch-state replication status.
///
/// It carries no node address, media path, account, token, or library data.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct ReplicationStatus {
    pub backend: ReplicationBackend,
    pub health: ReplicationHealth,
    /// More than one voter is present. The membership roster belongs to M3.
    pub clustered: bool,
    /// Raft term/index of the last entry applied to this node.
    pub last_applied_term: Option<u64>,
    pub last_applied_index: Option<u64>,
    /// Largest observed gap, or a conservative upper bound for a missing peer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub behind_by: Option<u64>,
    /// Unix seconds when this process last positively observed convergence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_converged_at: Option<i64>,
    /// Process-local applied-index baseline retained across degraded samples.
    ///
    /// This is classifier state, not part of the public JSON contract.
    #[serde(skip)]
    pub(crate) last_converged_index: Option<u64>,
    /// Unix seconds when this projection was sampled.
    pub checked_at: i64,
    /// Plain-language interpretation for clients that do not speak Raft.
    pub explanation: String,
}

impl ReplicationStatus {
    /// What a SQLite node answers: one server, never "synced", sampled at
    /// `checked_at` (Unix seconds).
    #[must_use]
    pub fn single_node(checked_at: i64) -> Self {
        Self {
            backend: ReplicationBackend::Sqlite,
            health: ReplicationHealth::SingleNode,
            clustered: false,
            last_applied_term: None,
            last_applied_index: None,
            behind_by: None,
            last_converged_at: None,
            last_converged_index: None,
            checked_at,
            explanation:
                "Watch progress is stored only on this server; this SQLite node is not clustered."
                    .to_owned(),
        }
    }
}

/// One coherent local Raft sample. `last_applied_index` is intentionally
/// not described as a commit index: OpenRaft's local watch does not prove a
/// quorum watermark on a follower.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PassiveRaftSample {
    pub node_id: u64,
    pub current_term: u64,
    pub leader_id: Option<u64>,
    pub last_applied_index: Option<u64>,
    pub leader_known: bool,
    pub is_leader: bool,
}

/// Privacy-safe projection of the latest quorum-confirmed commit proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuorumWatermarkSample {
    pub committed_index: u64,
    pub apply_lag_entries: Option<u64>,
}

/// Fixed-cardinality sizes sampled from this process's local Hiqlite tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateMachineBytes {
    pub db: u64,
    pub wal: u64,
    pub snapshots: u64,
    pub logs: u64,
}

/// Store-free view consumed by the Prometheus handler.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PassiveRaftMetricsView {
    pub local_source: bool,
    pub sample: Option<PassiveRaftSample>,
    pub age_seconds: Option<u64>,
    pub valid: bool,
    pub errors: u64,
    pub leader_changes: u64,
    pub watermark_source: bool,
    /// `true` only when this proof is bound to this process's local Raft
    /// term, leader observation, epoch, and applied index. A remote
    /// authority-only proof must never be used for a bounded replica read.
    pub watermark_requires_local_binding: bool,
    pub watermark: Option<QuorumWatermarkSample>,
    pub watermark_age_millis: Option<u64>,
    pub watermark_valid: bool,
    /// The current watermark source implements this binary's bounded
    /// local-read protocol. False keeps rolling upgrades on Authority.
    pub watermark_local_reads_supported: bool,
    pub watermark_errors: u64,
    pub snapshot_metrics: Option<DbSnapshotMetricsSnapshot>,
    pub state_machine_bytes: Option<StateMachineBytes>,
}

mod diagnostics;
pub use diagnostics::{
    DbSnapshotHistogram, DbSnapshotLastOutcome, DbSnapshotMetricsSnapshot, SnapshotTransportPhase,
    SnapshotTransportStatus, WalRuntimeState, WalStatusSnapshot,
    DB_SNAPSHOT_HISTOGRAM_BOUNDS_NANOS,
};
