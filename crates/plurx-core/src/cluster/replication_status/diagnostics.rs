//! Stable values consumed by operations status and metrics.

use serde::{Deserialize, Serialize};
use tokio::time::Instant;

/// Fixed upper bounds for database snapshot duration histograms.
#[cfg(feature = "hiqlite-store")]
pub use hiqlite::DB_SNAPSHOT_HISTOGRAM_BOUNDS_NANOS;

/// Bounds used by the shared metrics renderer. Standalone exposes no samples.
///
/// Nanoseconds keep the vendored hook integer-only. The application renders
/// the public Prometheus family in seconds with matching fixed labels.
#[cfg(not(feature = "hiqlite-store"))]
pub const DB_SNAPSHOT_HISTOGRAM_BOUNDS_NANOS: [u64; 16] = [
    1_000_000,
    2_500_000,
    5_000_000,
    10_000_000,
    25_000_000,
    50_000_000,
    100_000_000,
    250_000_000,
    500_000_000,
    1_000_000_000,
    5_000_000_000,
    10_000_000_000,
    30_000_000_000,
    60_000_000_000,
    120_000_000_000,
    300_000_000_000,
];

/// One coherent monotonic snapshot of a cumulative duration histogram.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DbSnapshotHistogram {
    pub count: u64,
    pub sum_nanos: u64,
    pub cumulative_buckets: [u64; DB_SNAPSHOT_HISTOGRAM_BOUNDS_NANOS.len()],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DbSnapshotLastOutcome {
    pub ok: bool,
    pub observed_at_unix_ms: u64,
    pub elapsed_nanos: u64,
}

/// Fixed operation/outcome projection of the database snapshot hooks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DbSnapshotMetricsSnapshot {
    pub storage_deferrals_total: u64,
    pub required_storage_bytes: Option<u64>,
    pub build_ok: DbSnapshotHistogram,
    pub build_error: DbSnapshotHistogram,
    pub install_ok: DbSnapshotHistogram,
    pub install_error: DbSnapshotHistogram,
    pub last_build: Option<DbSnapshotLastOutcome>,
    pub last_install: Option<DbSnapshotLastOutcome>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WalRuntimeState {
    Open,
    Syncing,
    Compacting,
    Stopping,
    Stopped,
    Error,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WalRecoveryObservation {
    pub observed_at_unix_ms: u64,
    pub operation: String,
    pub outcome: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BoundedWalError {
    pub observed_at_unix_ms: u64,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WalStatusSnapshot {
    pub state: WalRuntimeState,
    pub lock_owned: bool,
    pub unclean_start_observed: bool,
    pub sync_policy: String,
    pub segment_size_bytes: u64,
    pub segment_count: u64,
    pub allocated_bytes: u64,
    pub first_retained_index: Option<u64>,
    pub last_log_index: Option<u64>,
    pub last_purged_index: Option<u64>,
    pub last_durable_index: Option<u64>,
    pub last_sync_unix_ms: Option<u64>,
    pub last_compaction_unix_ms: Option<u64>,
    pub last_recovery: Option<WalRecoveryObservation>,
    pub last_error: Option<BoundedWalError>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotTransportPhase {
    Connecting,
    Transferring,
    AwaitingAcknowledgement,
    Installing,
    Retrying,
    Stalled,
    Failed,
    Complete,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotTransportDirection {
    Inbound,
    Outbound,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SnapshotTransportObservation {
    pub observing_node_id: u64,
    pub peer_node_id: u64,
    pub raft_group: String,
    pub boot_id: String,
    pub attempt_id: u64,
    /// Bounded operator-facing label; never use this as semantic identity.
    pub snapshot_id: Option<String>,
    /// Lowercase SHA-256 of the original snapshot ID for opaque correlation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_fingerprint: Option<String>,
    pub socket_epoch: u64,
    pub direction: SnapshotTransportDirection,
    pub attempted_offset: Option<u64>,
    pub acknowledged_offset: Option<u64>,
    pub locally_received_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub attempt_age_ms: Option<u64>,
    /// Maximum process-local sampling uncertainty for every serialized age.
    ///
    /// A direct producer emits zero. An aggregator replaces it with the
    /// bounded request-to-receipt interval and projects each age to the older
    /// edge of that interval, allowing consumers to compare only disjoint
    /// attempt ranges.
    #[serde(default)]
    pub age_uncertainty_ms: u64,
    pub last_acknowledgement_age_ms: Option<u64>,
    pub last_local_receive_age_ms: Option<u64>,
    pub active_deadline_remaining_ms: Option<u64>,
    pub sample_age_ms: u64,
    pub phase: SnapshotTransportPhase,
    /// Snapshot starts plus retry starts represented by this observation.
    /// Outbound replacements after failure remain in one logical recovery
    /// series; the first outbound snapshot after completion starts a new one.
    #[serde(default)]
    pub attempt_count: u64,
    pub reconnect_count: u64,
    pub retry_count: u64,
    pub last_error_category: Option<String>,
    pub operation_owns_work: bool,
}

/// Which end of a Raft WebSocket stream a [`RaftConnectionCount`] counts.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RaftConnectionDirection {
    /// Accepted by this node's Raft listener from `peer_node_id`.
    Inbound,
    /// Dialed by this node's Raft client to `peer_node_id`, in use or parked
    /// for reuse.
    Outbound,
    /// A direction this build does not know, from a newer peer. Never
    /// produced locally; lets an older reader keep the rest of the status.
    #[serde(other)]
    Unknown,
}

/// Raft WebSocket streams open on this node for one direction, group and
/// peer. A stream is counted from its authenticated handshake until both of
/// its socket halves are dropped, so the count is the sockets it holds. Each
/// outbound stream on one node is an inbound stream on its peer: a cluster
/// whose counts do not pair up holds a half-open connection.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RaftConnectionCount {
    pub direction: RaftConnectionDirection,
    pub raft_group: String,
    pub peer_node_id: u64,
    pub open: u64,
    /// Of an outbound `open`, how many sit in the Raft client's idle pool
    /// (Plurx patch 28) rather than with a live client. The difference is the
    /// streams Raft is using. Always zero inbound: a server cannot tell.
    #[serde(default)]
    pub parked: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SnapshotTransportStatus {
    pub schema_version: u32,
    pub observing_node_id: u64,
    pub observed_at_unix_ms: u64,
    #[serde(default)]
    pub owned_async_tasks: u64,
    /// The part of `owned_async_tasks` that belongs to Raft streams: a
    /// client's supervisor, reader and writer, and a server's handler, reader
    /// and writer. The rest are API, snapshot-executor and other tasks.
    #[serde(default)]
    pub raft_connection_async_tasks: u64,
    /// Open Raft streams by direction, group and peer; empty entries omitted.
    #[serde(default)]
    pub raft_connections: Vec<RaftConnectionCount>,
    pub observations: Vec<SnapshotTransportObservation>,
    /// Process-local receipt time assigned by an authenticated collector.
    ///
    /// This is deliberately absent from the wire schema. It lets a collector
    /// age independently completed peer responses to one local monotonic
    /// selection instant instead of pretending every response was sampled at
    /// the beginning of the fanout.
    #[serde(skip)]
    #[doc(hidden)]
    pub local_request_started_at: Option<Instant>,
    #[serde(skip)]
    #[doc(hidden)]
    pub local_receipt_at: Option<Instant>,
}

#[cfg(feature = "hiqlite-store")]
impl From<hiqlite::DbSnapshotHistogram> for DbSnapshotHistogram {
    fn from(raw: hiqlite::DbSnapshotHistogram) -> Self {
        Self {
            count: raw.count,
            sum_nanos: raw.sum_nanos,
            cumulative_buckets: raw.cumulative_buckets,
        }
    }
}

#[cfg(feature = "hiqlite-store")]
impl From<hiqlite::DbSnapshotLastOutcome> for DbSnapshotLastOutcome {
    fn from(raw: hiqlite::DbSnapshotLastOutcome) -> Self {
        Self {
            ok: raw.ok,
            observed_at_unix_ms: raw.observed_at_unix_ms,
            elapsed_nanos: raw.elapsed_nanos,
        }
    }
}

#[cfg(feature = "hiqlite-store")]
impl From<hiqlite::DbSnapshotMetricsSnapshot> for DbSnapshotMetricsSnapshot {
    fn from(raw: hiqlite::DbSnapshotMetricsSnapshot) -> Self {
        Self {
            storage_deferrals_total: raw.storage_deferrals_total,
            required_storage_bytes: raw.required_storage_bytes,
            build_ok: raw.build_ok.into(),
            build_error: raw.build_error.into(),
            install_ok: raw.install_ok.into(),
            install_error: raw.install_error.into(),
            last_build: raw.last_build.map(Into::into),
            last_install: raw.last_install.map(Into::into),
        }
    }
}

#[cfg(feature = "hiqlite-store")]
impl From<hiqlite::WalRuntimeState> for WalRuntimeState {
    fn from(raw: hiqlite::WalRuntimeState) -> Self {
        match raw {
            hiqlite::WalRuntimeState::Open => Self::Open,
            hiqlite::WalRuntimeState::Syncing => Self::Syncing,
            hiqlite::WalRuntimeState::Compacting => Self::Compacting,
            hiqlite::WalRuntimeState::Stopping => Self::Stopping,
            hiqlite::WalRuntimeState::Stopped => Self::Stopped,
            hiqlite::WalRuntimeState::Error => Self::Error,
        }
    }
}

#[cfg(feature = "hiqlite-store")]
impl From<hiqlite::WalRecoveryObservation> for WalRecoveryObservation {
    fn from(raw: hiqlite::WalRecoveryObservation) -> Self {
        Self {
            observed_at_unix_ms: raw.observed_at_unix_ms,
            operation: raw.operation,
            outcome: raw.outcome,
        }
    }
}

#[cfg(feature = "hiqlite-store")]
impl From<hiqlite::BoundedWalError> for BoundedWalError {
    fn from(raw: hiqlite::BoundedWalError) -> Self {
        Self {
            observed_at_unix_ms: raw.observed_at_unix_ms,
            message: raw.message,
        }
    }
}

#[cfg(feature = "hiqlite-store")]
impl From<hiqlite::WalStatusSnapshot> for WalStatusSnapshot {
    fn from(raw: hiqlite::WalStatusSnapshot) -> Self {
        Self {
            state: raw.state.into(),
            lock_owned: raw.lock_owned,
            unclean_start_observed: raw.unclean_start_observed,
            sync_policy: raw.sync_policy,
            segment_size_bytes: raw.segment_size_bytes,
            segment_count: raw.segment_count,
            allocated_bytes: raw.allocated_bytes,
            first_retained_index: raw.first_retained_index,
            last_log_index: raw.last_log_index,
            last_purged_index: raw.last_purged_index,
            last_durable_index: raw.last_durable_index,
            last_sync_unix_ms: raw.last_sync_unix_ms,
            last_compaction_unix_ms: raw.last_compaction_unix_ms,
            last_recovery: raw.last_recovery.map(Into::into),
            last_error: raw.last_error.map(Into::into),
        }
    }
}

#[cfg(feature = "hiqlite-store")]
impl From<hiqlite::SnapshotTransportPhase> for SnapshotTransportPhase {
    fn from(raw: hiqlite::SnapshotTransportPhase) -> Self {
        match raw {
            hiqlite::SnapshotTransportPhase::Connecting => Self::Connecting,
            hiqlite::SnapshotTransportPhase::Transferring => Self::Transferring,
            hiqlite::SnapshotTransportPhase::AwaitingAcknowledgement => {
                Self::AwaitingAcknowledgement
            }
            hiqlite::SnapshotTransportPhase::Installing => Self::Installing,
            hiqlite::SnapshotTransportPhase::Retrying => Self::Retrying,
            hiqlite::SnapshotTransportPhase::Stalled => Self::Stalled,
            hiqlite::SnapshotTransportPhase::Failed => Self::Failed,
            hiqlite::SnapshotTransportPhase::Complete => Self::Complete,
        }
    }
}

#[cfg(feature = "hiqlite-store")]
impl From<hiqlite::SnapshotTransportDirection> for SnapshotTransportDirection {
    fn from(raw: hiqlite::SnapshotTransportDirection) -> Self {
        match raw {
            hiqlite::SnapshotTransportDirection::Inbound => Self::Inbound,
            hiqlite::SnapshotTransportDirection::Outbound => Self::Outbound,
        }
    }
}

#[cfg(feature = "hiqlite-store")]
impl From<hiqlite::SnapshotTransportObservation> for SnapshotTransportObservation {
    fn from(raw: hiqlite::SnapshotTransportObservation) -> Self {
        Self {
            observing_node_id: raw.observing_node_id,
            peer_node_id: raw.peer_node_id,
            raft_group: raw.raft_group,
            boot_id: raw.boot_id,
            attempt_id: raw.attempt_id,
            snapshot_id: raw.snapshot_id,
            snapshot_fingerprint: raw.snapshot_fingerprint,
            socket_epoch: raw.socket_epoch,
            direction: raw.direction.into(),
            attempted_offset: raw.attempted_offset,
            acknowledged_offset: raw.acknowledged_offset,
            locally_received_bytes: raw.locally_received_bytes,
            total_bytes: raw.total_bytes,
            attempt_age_ms: raw.attempt_age_ms,
            age_uncertainty_ms: raw.age_uncertainty_ms,
            last_acknowledgement_age_ms: raw.last_acknowledgement_age_ms,
            last_local_receive_age_ms: raw.last_local_receive_age_ms,
            active_deadline_remaining_ms: raw.active_deadline_remaining_ms,
            sample_age_ms: raw.sample_age_ms,
            phase: raw.phase.into(),
            attempt_count: raw.attempt_count,
            reconnect_count: raw.reconnect_count,
            retry_count: raw.retry_count,
            last_error_category: raw.last_error_category,
            operation_owns_work: raw.operation_owns_work,
        }
    }
}

#[cfg(feature = "hiqlite-store")]
impl From<hiqlite::RaftConnectionDirection> for RaftConnectionDirection {
    fn from(raw: hiqlite::RaftConnectionDirection) -> Self {
        match raw {
            hiqlite::RaftConnectionDirection::Inbound => Self::Inbound,
            hiqlite::RaftConnectionDirection::Outbound => Self::Outbound,
            hiqlite::RaftConnectionDirection::Unknown => Self::Unknown,
        }
    }
}

#[cfg(feature = "hiqlite-store")]
impl From<hiqlite::RaftConnectionCount> for RaftConnectionCount {
    fn from(raw: hiqlite::RaftConnectionCount) -> Self {
        Self {
            direction: raw.direction.into(),
            raft_group: raw.raft_group,
            peer_node_id: raw.peer_node_id,
            open: raw.open,
            parked: raw.parked,
        }
    }
}

#[cfg(feature = "hiqlite-store")]
impl From<hiqlite::SnapshotTransportStatus> for SnapshotTransportStatus {
    fn from(raw: hiqlite::SnapshotTransportStatus) -> Self {
        Self {
            schema_version: raw.schema_version,
            observing_node_id: raw.observing_node_id,
            observed_at_unix_ms: raw.observed_at_unix_ms,
            owned_async_tasks: raw.owned_async_tasks,
            raft_connection_async_tasks: raw.raft_connection_async_tasks,
            raft_connections: raw.raft_connections.into_iter().map(Into::into).collect(),
            observations: raw.observations.into_iter().map(Into::into).collect(),
            local_request_started_at: raw.local_request_started_at,
            local_receipt_at: raw.local_receipt_at,
        }
    }
}
