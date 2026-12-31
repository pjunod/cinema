// Copyright 2026 Sebastian Dobe <sebastiandobe@mailbox.org>

#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(doc, feature(doc_cfg))]

#[cfg(all(feature = "cast_ints", feature = "cast_ints_unchecked"))]
compile_error!("features `cast_ints` and `cast_ints_unchecked` are mutually exclusive!");

#[cfg(all(
    feature = "jemalloc",
    not(target_env = "msvc"),
    not(feature = "__profiling")
))]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

pub use hiqlite_wal::LogSync;
pub use reduction::ReductionFenceReference;
mod reduction;
#[cfg(feature = "sqlite")]
pub use hiqlite_wal::{
    BoundedWalError, WalRecoveryObservation, WalRuntimeState, WalStatusHandle, WalStatusSnapshot,
};
pub use openraft::SnapshotPolicy;
use serde::{Deserialize, Serialize};
use std::fmt::{Debug, Display};
#[cfg(any(feature = "sqlite", feature = "cache"))]
use std::time::Duration;

/// Maximum time detached client recovery may spend discovering a new leader.
///
/// The caller's operation deadline may expire first; discovery intentionally
/// continues in its spawned task so a bounded exact-state retry can use the
/// newly authenticated leader without restarting the election wait.
#[cfg(any(feature = "sqlite", feature = "cache"))]
pub const LEADER_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(8);

/// Bound for one authenticated API WebSocket connection attempt.
#[cfg(any(feature = "sqlite", feature = "cache"))]
pub const LEADER_STREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// End-to-end bound for handing a discovered leader to the stream manager.
///
/// The manager receives leader changes on a dedicated control channel even
/// while a connection attempt is in progress. The extra second above
/// [`LEADER_STREAM_CONNECT_TIMEOUT`] covers enqueueing and task scheduling;
/// acknowledgement is sent only after the replacement stream is usable.
#[cfg(any(feature = "sqlite", feature = "cache"))]
pub const LEADER_STREAM_HANDOFF_TIMEOUT: Duration = Duration::from_secs(6);

/// Whole detached recovery bound before one retried operation is issued.
#[cfg(any(feature = "sqlite", feature = "cache"))]
pub const LEADER_RETRY_RECOVERY_TIMEOUT: Duration = Duration::from_secs(14);

#[cfg(feature = "sqlite")]
pub use crate::client::{
    DB_LOCAL_READ_PROTOCOL_VERSION, DbQuorumWatermark, LocalDbCoreStop, LocalDbMembershipSnapshot,
    LocalDbRaftMetrics, LocalDbRaftSnapshot, LocalSingletonAuthorityWatch,
    LocalSingletonWriteAuthority, WriteAck,
};
/// The database Raft metrics [`Client::metrics_db`] returns (Raft ids are `u64`), named so a
/// caller can forward them without depending on `openraft` itself (Plurx).
#[cfg(feature = "sqlite")]
pub type DbRaftMetrics = openraft::RaftMetrics<u64, Node>;
#[cfg(feature = "sqlite")]
pub use crate::applied_cut::{AppliedCut, AppliedCutReceiver};
#[cfg(feature = "sqlite")]
pub use crate::applied_mark::{
    APPLIED_MARK_MAX_TABLES, AppliedMarkHandle, AppliedMarkObservation, AppliedSlot, AppliedWatch,
    DB_READ_POOL_WAIT_BOUNDS_NANOS, DbReadPoolWait, db_read_pool_wait,
};
#[cfg(feature = "validation-test-helpers")]
pub use crate::network::raft_client::validation_set_raft_partitioned;
#[cfg(feature = "sqlite")]
pub use crate::snapshot_metrics::{
    DB_SNAPSHOT_HISTOGRAM_BOUNDS_NANOS, DbSnapshotHistogram, DbSnapshotLastOutcome,
    DbSnapshotMetricsSnapshot, LocalDbSnapshotMetrics,
};
#[cfg(feature = "sqlite")]
use crate::store::state_machine::sqlite::state_machine::Response;
#[cfg(feature = "validation-test-helpers")]
pub use crate::store::state_machine::sqlite::state_machine::{
    validation_applied_payload_counts, validation_applied_sql_class_counts,
    validation_apply_pause_observed, validation_pause_apply,
    validation_register_applied_sql_classes, validation_resume_apply,
    validation_wait_until_apply_paused,
};
#[cfg(any(feature = "sqlite", feature = "cache"))]
pub use crate::transport_status::{
    LocalSnapshotTransportStatus, RaftConnectionCount, RaftConnectionDirection,
    SnapshotTransportDirection, SnapshotTransportObservation, SnapshotTransportPhase,
    SnapshotTransportStatus,
};
#[cfg(any(feature = "sqlite", feature = "cache"))]
pub use crate::network::management::HEADER_NAME_RECONCILE_MEMBERSHIP;
pub use crate::{client::Client, error::Error};
#[cfg(any(feature = "sqlite", feature = "cache"))]
pub use config::{NodeConfig, NodeListeners, RaftConfig, RateLimitConfig};
#[cfg(feature = "sqlite")]
pub use query::cust_types::VecText;

#[cfg(feature = "sqlite")]
pub use crate::query::rows::Row;
#[cfg(feature = "sqlite")]
pub use crate::store::state_machine::sqlite::writer::{
    DbWriterAbandonedReplies, db_writer_abandoned_replies,
};
#[cfg(feature = "sqlite")]
pub use crate::store::state_machine::sqlite::{
    param::Param,
    state_machine::{Params, StateMachineData},
    transaction_variable::{StmtColumn, StmtIndex},
};
#[cfg(feature = "dlock")]
pub use client::dlock::Lock;
#[cfg(feature = "sqlite")]
pub use migration::AppliedMigration;

#[cfg(any(feature = "sqlite", feature = "cache"))]
mod app_state;
#[cfg(any(feature = "sqlite", feature = "cache"))]
mod client;
#[cfg(any(feature = "sqlite", feature = "cache"))]
mod config;
#[cfg(all(any(feature = "sqlite", feature = "cache"), feature = "toml"))]
mod config_toml;
#[cfg(any(feature = "sqlite", feature = "cache"))]
mod error;
#[cfg(any(feature = "sqlite", feature = "cache"))]
mod helpers;
#[cfg(any(feature = "sqlite", feature = "cache"))]
mod init;
pub mod membership_admission;
#[cfg(any(feature = "sqlite", feature = "cache"))]
mod network;
#[cfg(any(feature = "sqlite", feature = "cache"))]
mod start;
mod startup_cleanup;
#[cfg(any(feature = "sqlite", feature = "cache"))]
mod store;

#[cfg(feature = "sqlite")]
mod applied_cut;
#[cfg(feature = "sqlite")]
mod applied_mark;
#[cfg(feature = "sqlite")]
mod held_entry;
#[cfg(feature = "sqlite")]
pub use held_entry::HeldEntry;
#[cfg(feature = "sqlite")]
mod proposal_gate;
#[cfg(feature = "sqlite")]
pub use proposal_gate::{ProposalHold, ProposalsClosed};
/// Plurx patch 31: the database Raft's own metrics, as
/// `Client::wait_local_db_metrics` and `Client::metrics_db` return them.
#[cfg(feature = "sqlite")]
pub type RaftMetricsDb = openraft::RaftMetrics<NodeId, Node>;
#[cfg(feature = "backup")]
mod backup;
#[cfg(feature = "dashboard")]
mod dashboard;
#[cfg(feature = "sqlite")]
mod migration;
#[cfg(feature = "sqlite")]
mod query;
#[cfg(feature = "sqlite")]
pub mod snapshot_admission;
#[cfg(feature = "sqlite")]
mod snapshot_metrics;
#[cfg(any(feature = "sqlite", feature = "cache"))]
mod split_brain_check;
#[cfg(any(feature = "sqlite", feature = "cache"))]
mod transport_status;

#[cfg(feature = "macros")]
pub mod macros;

/// Exports and types to set up a connection to an S3 storage bucket.
/// Needs the feature `s3` enabled.
#[cfg(feature = "s3")]
pub mod s3;

/// Contains everything to start the server binary.
/// Changes inside this module are not considered breaking changes.
/// They should only be used internally to compile the standalone binary.
#[cfg(feature = "server")]
pub mod server;

mod http_client;
#[cfg(any(feature = "sqlite", feature = "cache"))]
pub mod tls;

type NodeId = u64;

pub trait CacheVariants {
    /// Returns the Enum Variants index, strictly matching the output of `hiqlite_cache_variants()`.
    fn hiqlite_cache_index(&self) -> usize;

    /// Returns the Enum Variants as `(idx, name)` in strictly ascending order, starting at `0`.
    fn hiqlite_cache_variants() -> &'static [(usize, &'static str)];
}

/// A Raft / Hiqlite node
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct Node {
    /// Each Raft config must include one Node with `id == 1`.
    /// Node `1` will care about init and setup if the Raft does not exit yet or
    /// if other Nodes need to join.
    pub id: NodeId,
    /// The Raft internal address. This is separated from the API address and runs on
    /// a different server and port to make it possible to boost security and split
    /// network bandwidth. The internal Raft API should never be exposed to the public.
    pub addr_raft: String,
    /// The public API address. To this address, the `Client`s will connect to talk
    /// to other Raft Leader nodes over the network if necessary.
    pub addr_api: String,
}

impl Display for Node {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Node {{ id: {}, rpc_addr: {}, api_addr: {} }}",
            self.id, self.addr_raft, self.addr_api
        )
    }
}

#[cfg(feature = "sqlite")]
mod empty {
    use crate::CacheVariants;

    #[derive(Debug)]
    pub enum Empty {}

    impl CacheVariants for Empty {
        fn hiqlite_cache_index(&self) -> usize {
            unreachable!()
        }

        fn hiqlite_cache_variants() -> &'static [(usize, &'static str)] {
            &[]
        }
    }
}

pub use start::StartupResources;

/// Start with caller-owned resources and the ordinary membership policy.
#[cfg(feature = "sqlite")]
pub async fn start_node_with_membership_admission_and_resources(
    node_config: NodeConfig,
    admission: std::sync::Arc<dyn membership_admission::MembershipAdmission>,
    resources: StartupResources,
) -> Result<Client, Error> {
    start::start_node_inner_with_resources::<empty::Empty>(
        Box::new(node_config),
        Some(admission),
        start::StartupPhase::Normal,
        resources,
    )
    .await
}

/// Start clock observation while preserving caller resource ownership.
#[cfg(feature = "sqlite")]
pub async fn start_node_for_clock_observation_with_resources(
    node_config: NodeConfig,
    admission: std::sync::Arc<dyn membership_admission::MembershipAdmission>,
    resources: StartupResources,
) -> Result<Client, Error> {
    start::start_node_inner_with_resources::<empty::Empty>(
        Box::new(node_config),
        Some(admission),
        start::StartupPhase::ClockObservation,
        resources,
    )
    .await
}

/// The main entry function to start a Raft / Hiqlite node.
/// # Panics
/// If an incorrect `node_config` was given.
#[cfg(feature = "sqlite")]
pub async fn start_node(node_config: NodeConfig) -> Result<Client, Error> {
    start::start_node_inner::<empty::Empty>(
        Box::new(node_config),
        None,
        start::StartupPhase::Normal,
    )
    .await
}

/// Install caller-owned membership admission before management listeners or
/// startup joining run. This is not a configuration flag or a policy default.
#[cfg(feature = "sqlite")]
pub async fn start_node_with_membership_admission(
    node_config: NodeConfig,
    admission: std::sync::Arc<dyn membership_admission::MembershipAdmission>,
) -> Result<Client, Error> {
    start::start_node_inner::<empty::Empty>(
        Box::new(node_config),
        Some(admission),
        start::StartupPhase::Normal,
    )
    .await
}

/// Reach committed learner state without auto-promotion or activation jobs.
/// The caller retains desired role and owns authenticated observation before
/// separately requesting promotion. Pristine singleton initialization is
/// unchanged and may already produce an actual voter.
#[cfg(feature = "sqlite")]
pub async fn start_node_for_clock_observation(
    node_config: NodeConfig,
    admission: std::sync::Arc<dyn membership_admission::MembershipAdmission>,
) -> Result<Client, Error> {
    start::start_node_inner::<empty::Empty>(
        Box::new(node_config),
        Some(admission),
        start::StartupPhase::ClockObservation,
    )
    .await
}

/// The main entry function to start a Raft / Hiqlite node.
/// With the `cache` feature enabled, you need to provide the generic enum which
/// will function as the Cache Index value to decide between multiple caches.
/// # Panics
/// If an incorrect `node_config` was given.
#[cfg(feature = "cache")]
pub async fn start_node_with_cache<C>(node_config: NodeConfig) -> Result<Client, Error>
where
    C: Debug + CacheVariants,
{
    start::start_node_inner::<C>(Box::new(node_config), None, start::StartupPhase::Normal).await
}

#[cfg(feature = "sqlite")]
mod append_timing;
#[cfg(feature = "sqlite")]
pub use append_timing::{
    AppendTimingObservation, AppendTimingSnapshot, AppendTimingStage, append_timing_observations,
};
