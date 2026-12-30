//! The plain values cluster membership answers with.
//!
//! These types carry no replication mechanism: a standalone build names
//! them as well as a clustered one, so the daemon's cluster facade can answer
//! every question with the same types whichever backend serves it
//! (`docs/cluster/STANDALONE-SQLITE-PORT.md`, slice 2). `cluster::membership`
//! re-exports each one, so cluster code keeps its paths. Behaviour that needs
//! the replicated store (signing, guards, SQL) stays with the manager there;
//! opaque proofs keep their fields private to `cluster`.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::clock::{ClockMembershipIdentity, ClockRefusal};
use super::replication_status::ReplicationStatus;
use crate::store::{ArtworkRepairFence, CacheAdminMutationClaim};

#[cfg(not(feature = "hiqlite-store"))]
pub use crate::{
    sharing_receiver_delivery::IngressCustodyMembers,
    sharing_source_sessions::SourceAdmissionMembers,
};

/// Reads answered by a the roster directory, by outcome: `hit` from the cached
/// snapshot, `reload` a read that replaced it, `uncached` a read that could
/// not be cached (no stamp, or the roster moved during the read).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PeerDirectoryReadCounts {
    pub hit: u64,
    pub reload: u64,
    pub uncached: u64,
}

/// A committed roster larger than this is not a bounded operations surface.
/// Fail closed instead of truncating identities or materializing an
/// arbitrarily large replicated directory. This is deliberately larger than
/// the operations probe limit: every committed identity still has to render,
/// while only the first eight are probed.
pub(super) const MAX_COMMITTED_ROSTER_MEMBERS: usize = 64;
/// Maximum remote peers in a cache-admin revocation barrier. Unlike the
/// diagnostics probe budget below, credential invalidation must cover every
/// committed member other than the local node.
pub const MAX_CACHE_ADMIN_REVOCATION_PEERS: usize = MAX_COMMITTED_ROSTER_MEMBERS - 1;
/// The operations page is one bounded fan-out, not a general cluster crawler.
pub const MAX_OPERATIONS_PEERS: usize = 8;

/// Closed, bounded capability requirements. No caller-supplied identifier can
/// become SQL, and an empty capability set cannot authorize a new writer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharingMemberFloor {
    SessionPrincipal,
    CatalogueItemIdentity,
    PrincipalAndCatalogue,
    PurposeKeys,
    IngressCustody,
    AllSharing,
    PlexSource,
}

/// What a cluster member was *admitted* as.
///
/// This is the durable admission record, not the effective role. Whether a
/// process may act as a voter right now is decided by live committed Raft
/// membership ([`MembershipManager::local_node_is_committed_voter`]); this
/// enum only says which protocol admitted it and therefore what its own
/// startup is allowed to do. Anything that reads it to decide about leadership
/// or singleton work is a bug — a learner can be promoted while it runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClusterRole {
    /// Carries a vote, may become leader, may run leader-singleton work.
    #[default]
    Voter,
    /// Receives replication and nothing else.
    Learner,
}

impl ClusterRole {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Voter => "voter",
            Self::Learner => "learner",
        }
    }

    #[must_use]
    pub fn is_learner(self) -> bool {
        matches!(self, Self::Learner)
    }
}

/// Effective local HTTP capacity role from committed membership plus the
/// durable removal fence. This is intentionally not the boot/admission role:
/// promotion takes effect without restarting the daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalServingRole {
    Unclustered,
    Voter,
    Learner,
    Fenced,
}

/// What a stopping node did about Raft leadership before its drain.
///
/// [`MembershipManager::handoff_for_shutdown`] never fails: whatever it
/// returns, the caller carries on stopping. The value exists so the one log
/// line, and the tests, can say what happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutdownHandoff {
    /// SQLite or a process without a replicated store: there is no Raft.
    NotReplicated,
    /// This node does not lead, so there is nothing to move.
    NotLeader,
    /// This node is the only voter; no successor can exist.
    SoleVoter,
    /// A majority of the survivors confirmed `successor` as leader.
    HandedOff { successor: u64 },
    /// No reachable, caught-up voter outside maintenance could campaign.
    NoCandidate,
    /// Leadership had not moved when the one bounded wait ran out.
    TimedOut,
    /// Reading status, triggering the election or confirming it failed.
    Failed,
    /// This node's Raft core had already stopped (a fatal storage error),
    /// so nothing could move; its last metrics may still name it leader.
    CoreStopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerAuthAdmissionRefusal {
    RateLimited,
    ReplayCapacity,
}

#[derive(Debug, thiserror::Error)]
pub enum MembershipError {
    #[error("peer authentication admission refused: {0:?}")]
    PeerAuthenticationAdmission(PeerAuthAdmissionRefusal),
    #[error("cluster clock cannot authorize new membership authority: {0:?}")]
    ClockUnbounded(ClockRefusal),
    #[error("cluster membership is unavailable while this node uses SQLite recovery")]
    Unavailable,
    #[error("join token is invalid")]
    InvalidToken,
    #[error("join token expired before it was redeemed")]
    ExpiredToken,
    #[error("join token has already been redeemed")]
    ReusedToken,
    #[error("join token is already reserved for another node")]
    ReservedToken,
    #[error("joining binary is incompatible with this cluster")]
    Incompatible,
    #[error("cluster HTTP endpoint must be an http(s) origin without credentials or a path")]
    InvalidHttpEndpoint,
    #[error("cluster HTTP endpoint is already owned by another active node")]
    HttpEndpointInUse,
    #[error("cluster node identity is already present in membership history")]
    NodeIdentityInUse,
    #[error("finish upgrading every active cluster node before changing membership")]
    MembershipUpgradeRequired,
    /// Activation was refused because at least one active node is not running
    /// a binary that has proven the learner protocol. Naming them is the point:
    /// "finish upgrading" is not actionable at 3am without the roster.
    #[error(
        "these cluster nodes are not running a binary that supports the learner protocol: {}; \
         upgrade each of them, let one heartbeat interval pass, then activate again",
        .0.join(", ")
    )]
    LearnerProtocolUpgradeRequired(Vec<String>),
    /// A learner was asked for on a cluster that has not activated the
    /// protocol that admits one. Deploying this binary does not activate it;
    /// only the explicit admin operation does.
    #[error(
        "this cluster has not activated the learner protocol, so it cannot admit a non-voting \
         node; activate it from an admin session once every node reports ready, then retry"
    )]
    LearnerProtocolInactive,
    /// Deactivation was refused because removing protocol 5 would strand a
    /// node that only exists under it.
    ///
    /// The two rosters are carried separately because they are two different
    /// claims. `admitted` is the durable role column and names nodes this
    /// cluster admitted as learners. `non_voting` is committed Raft membership
    /// and names members that hold no vote — which, mid-join, includes an
    /// ordinary voter the vendored client has added but not yet promoted.
    /// Collapsing them told an operator that a healthy voter was a learner.
    #[error(
        "deactivating the learner protocol would strand cluster members{}{}; remove them first, \
         then deactivate",
        crate::cluster::membership_types::roster_clause(" admitted as learners: ", .admitted),
        crate::cluster::membership_types::roster_clause(
            " that committed membership currently lists as non-voting (a voter that is still \
             mid-join appears here and settles on its own): ",
            .non_voting
        )
    )]
    LearnerProtocolInUse {
        admitted: Vec<String>,
        non_voting: Vec<String>,
    },
    /// Activation was refused because a node is between redeeming its join
    /// token and proving anything about the binary it runs. Such a node is
    /// deliberately invisible to the capability roster — it has not
    /// heartbeated yet — so without this it would be activated straight past
    /// and could never open its store again while still counting for quorum.
    #[error(
        "these cluster nodes are mid-join and have not yet proven what binary they run: {}; \
         wait for the join to finish, or remove the node if it is not coming back, then activate",
        .0.join(", ")
    )]
    JoinInFlight(Vec<String>),
    /// Activation was refused because a node that is still a member has said
    /// nothing for long enough that no claim about its running binary can be
    /// current. A wall-clock window is a weak proof of presence and a good
    /// proof of absence, which is all this needs.
    #[error(
        "these cluster members have not heartbeated in over {minutes} minutes, so activation \
         cannot tell what binary they would come back running and could lock them out: {}; \
         start them or remove them, then activate",
        .nodes.join(", ")
    )]
    LearnerProtocolNodeAbsent { nodes: Vec<String>, minutes: i64 },
    /// A guarded protocol change lost its compare-and-swap and the re-read
    /// roster came back empty, so nothing can be named. Saying "upgrade these
    /// nodes: []" is worse than saying what actually happened.
    #[error(
        "the cluster's protocol range changed while this operation was committing; re-read the \
         cluster status and retry"
    )]
    ProtocolRangeChanged,
    /// The write is committed by the leader and the client routes it there, so
    /// this is the state an operator can actually act on: right now there is no
    /// leader to route to.
    #[error("the cluster has no elected leader to commit this operation; retry after an election")]
    LeaderUnavailable,
    #[error(
        "node removal remains pending after the membership change was rejected: {0}; finish upgrading every cluster node and retry this removal"
    )]
    RemovalPending(String),
    #[error("node was not found in current cluster membership")]
    NodeNotFound,
    /// The target is a committed member that carries no vote — a learner, or a
    /// voter Raft has added but not yet promoted. The roster lists it, so
    /// "not found" would be a lie; this release simply has no removal path for
    /// it yet.
    #[error(
        "cluster member {0} carries no vote, and this release can only remove voters; it has to \
         be shut down and its data directory discarded"
    )]
    NonVoterRemovalUnsupported(String),
    #[error("node {0} is not a non-voting learner that can be promoted")]
    PromotionRequiresLearner(String),
    #[error(
        "learner {0} has not published a fresh zero-lag quorum/apply proof; wait for catch-up and retry"
    )]
    LearnerNotReady(String),
    #[error(
        "learner {node_id} failed voter storage preflight: at least {required_bytes} bytes of durable headroom are required"
    )]
    VoterStoragePreflight {
        node_id: String,
        required_bytes: u64,
    },
    #[error("learner lifecycle operation for {0} is already pending; retry the same operation")]
    LearnerLifecyclePending(String),
    #[error("the current Raft leader cannot be removed; retry after leadership moves")]
    LeaderRemoval,
    #[error("the local voter must use the graceful leave operation")]
    SelfRemovalRequiresLeave,
    #[error("the leave request targeted a different local cluster node")]
    LeaveNodeMismatch,
    #[error("the local node is no longer an active cluster voter")]
    LocalNodeNotActive,
    #[error("removal would leave fewer than two voters and lose the reconfiguration quorum")]
    QuorumLoss,
    #[error("node maintenance operation for {0} conflicts with another cluster lifecycle change")]
    MaintenanceConflict(String),
    /// This node's Raft log still begins at the restore that installed its
    /// image, so a joiner would replicate from that first entry and never be
    /// sent the restored rows. It clears once a snapshot is published.
    #[error(
        "this cluster was restored from a backup and this node has not published a snapshot \
         that covers the restored database, so a joining node would start with an empty \
         database; restart the restored voter while it is the only member (it publishes the \
         snapshot before serving), or run `plurxd cluster backup` against the leader, then retry"
    )]
    RestoredImageNotTransferable,
    #[error("another node already owns the cluster's planned-outage lease")]
    ClusterOperationPending,
    #[error(
        "putting voter {0} into maintenance would leave fewer reachable voters than the cluster quorum during its restart"
    )]
    MaintenanceWouldLoseQuorum(String),
    #[error("node {0} must be reachable and caught up before maintenance can be cleared")]
    MaintenanceResumeUnsafe(String),
    #[error("the cluster cannot force an election without a reachable voter quorum")]
    ElectionQuorumUnavailable,
    #[error(
        "the cluster has no healthy caught-up follower that can safely campaign for leadership"
    )]
    ElectionCandidateUnavailable,
    #[error("force election is unavailable while a node lifecycle operation is pending")]
    ElectionLifecyclePending,
    #[error("node owns active media sessions that must drain before removal")]
    ActiveMediaSessions,
    /// The removal was refused because this node's offline work could not be
    /// resolved by the §6.7 rule. The payload is the operator-visible reason;
    /// lifting the blanket refusal must not turn removal into "always
    /// succeeds", so what stopped it has to be sayable.
    #[error("node owns offline work that could not be resolved: {0}")]
    OfflineWork(String),
    /// Preserve Hiqlite's typed routing verdict so a caller can distinguish a
    /// read-only operation that lost its leader from a semantic membership
    /// refusal. The public error code and message remain backward-compatible.
    #[error("cluster membership operation failed: LeaderChange: {0}")]
    LeaderChanged(String),
    #[error("cluster membership operation failed: {0}")]
    Internal(String),
}

/// Render one labelled roster into a refusal, or nothing when it is empty.
///
/// Two rosters that answer different questions have to stay labelled in the
/// message an operator reads, and an empty one must not leave a dangling
/// label behind.
#[doc(hidden)]
#[must_use]
pub fn roster_clause(label: &str, nodes: &[String]) -> String {
    if nodes.is_empty() {
        String::new()
    } else {
        format!("{label}{}", nodes.join(", "))
    }
}

impl MembershipError {
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::PeerAuthenticationAdmission(PeerAuthAdmissionRefusal::RateLimited) => {
                "cluster_peer_auth_rate_limited"
            }
            Self::PeerAuthenticationAdmission(PeerAuthAdmissionRefusal::ReplayCapacity) => {
                "cluster_peer_auth_replay_capacity"
            }
            Self::ClockUnbounded(_) => super::clock::CLOCK_REFUSAL_CODE,
            Self::Unavailable => "membership_unavailable",
            Self::InvalidToken => "join_token_invalid",
            Self::ExpiredToken => "join_token_expired",
            Self::ReusedToken => "join_token_reused",
            Self::ReservedToken => "join_token_reserved",
            Self::Incompatible => "join_incompatible",
            Self::InvalidHttpEndpoint => "cluster_http_endpoint_invalid",
            Self::HttpEndpointInUse => "cluster_http_endpoint_in_use",
            Self::NodeIdentityInUse => "cluster_node_identity_in_use",
            Self::MembershipUpgradeRequired => "membership_upgrade_required",
            Self::LearnerProtocolUpgradeRequired(_) => "learner_protocol_upgrade_required",
            Self::LearnerProtocolInactive => "learner_protocol_inactive",
            Self::LearnerProtocolInUse { .. } => "learner_protocol_in_use",
            Self::JoinInFlight(_) => "join_in_flight",
            Self::LearnerProtocolNodeAbsent { .. } => "learner_protocol_node_absent",
            Self::ProtocolRangeChanged => "cluster_protocol_range_changed",
            Self::LeaderUnavailable => "cluster_leader_unavailable",
            Self::RemovalPending(_) => "membership_removal_pending",
            Self::NodeNotFound => "cluster_node_not_found",
            Self::NonVoterRemovalUnsupported(_) => "cluster_non_voter_removal_unsupported",
            Self::PromotionRequiresLearner(_) => "promotion_requires_learner",
            Self::LearnerNotReady(_) => "learner_not_ready",
            Self::VoterStoragePreflight { .. } => "voter_storage_preflight_failed",
            Self::LearnerLifecyclePending(_) => "learner_lifecycle_pending",
            Self::LeaderRemoval => "cluster_leader_removal_refused",
            Self::SelfRemovalRequiresLeave => "self_removal_requires_leave",
            Self::LeaveNodeMismatch => "leave_node_mismatch",
            Self::LocalNodeNotActive => "local_node_not_active",
            Self::QuorumLoss => "removal_would_lose_quorum",
            Self::MaintenanceConflict(_) => "maintenance_conflict",
            Self::RestoredImageNotTransferable => "restored_image_not_transferable",
            Self::ClusterOperationPending => "cluster_operation_pending",
            Self::MaintenanceWouldLoseQuorum(_) => "maintenance_would_lose_quorum",
            Self::MaintenanceResumeUnsafe(_) => "maintenance_resume_unsafe",
            Self::ElectionQuorumUnavailable => "election_quorum_unavailable",
            Self::ElectionCandidateUnavailable => "election_candidate_unavailable",
            Self::ElectionLifecyclePending => "election_lifecycle_pending",
            Self::ActiveMediaSessions => "media_sessions_active",
            Self::OfflineWork(_) => "node_owns_offline_work",
            Self::LeaderChanged(_) | Self::Internal(_) => "membership_internal",
        }
    }
}

/// Wire declarations stay closed and bounded. Production defaults remain
/// unadvertised until both writer implementations have been qualified.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharingJoinCapabilities {
    #[serde(default)]
    pub session_principal: bool,
    #[serde(default)]
    pub catalogue_item_identity: bool,
    #[serde(default)]
    pub purpose_keys: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedeemJoinRequest {
    /// SHA-256 of the bearer held by the joining node. The coordinator needs
    /// only proof of possession; sending the self-contained token would put
    /// every cluster secret on the public HTTP wire.
    pub token_digest: String,
    pub raft_id: u64,
    pub node_id: String,
    /// The joining machine's OS hostname, reduced to its first DNS label.
    /// Defaulting keeps an interrupted request from an older binary resumable;
    /// its first current heartbeat fills the additive hostname table.
    #[serde(default)]
    pub hostname: String,
    pub raft_address: String,
    pub api_address: String,
    /// Explicitly advertised plurxd endpoint. This remains cluster-internal;
    /// public membership projections intentionally omit it.
    #[serde(default)]
    pub http_base: String,
    pub schema_version: i64,
    /// The oldest protocol the joining binary implements, and the field a
    /// coordinator that predates the range compares for exact equality.
    pub protocol_version: i64,
    /// The joining binary's supported protocol range. A joiner that predates
    /// P6 omits both, and [`RedeemJoinRequest::declared_protocol_range`] then
    /// reads its single scalar as the one-element range it actually is.
    #[serde(default)]
    pub protocol_min: i64,
    #[serde(default)]
    pub protocol_max: i64,
    /// Transaction-local admission proof for clusters that have Live TV
    /// enabled. Older binaries omit this additive field and are rejected by
    /// replicated triggers before they can become a serving member.
    #[serde(default)]
    pub live_tv_v1: bool,
    /// Additive closed declarations. Missing fields prove neither capability.
    #[serde(default)]
    pub sharing: SharingJoinCapabilities,
}

impl RedeemJoinRequest {
    /// The inclusive protocol range this joiner claims to implement.
    #[must_use]
    pub fn declared_protocol_range(&self) -> (i64, i64) {
        if self.protocol_min > 0 && self.protocol_max >= self.protocol_min {
            (self.protocol_min, self.protocol_max)
        } else {
            (self.protocol_version, self.protocol_version)
        }
    }
}

impl std::fmt::Debug for RedeemJoinRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RedeemJoinRequest")
            .field("token_digest", &"<redacted>")
            .field("raft_id", &self.raft_id)
            .field("node_id", &self.node_id)
            .field("hostname", &self.hostname)
            .field("raft_address", &self.raft_address)
            .field("api_address", &self.api_address)
            .field("schema_version", &self.schema_version)
            .field("protocol_version", &self.protocol_version)
            .field("protocol_range", &self.declared_protocol_range())
            .field("live_tv_v1", &self.live_tv_v1)
            .field("sharing", &self.sharing)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinalizeJoinRequest {
    pub token_digest: String,
    pub raft_id: u64,
    pub node_id: String,
}

impl std::fmt::Debug for FinalizeJoinRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FinalizeJoinRequest")
            .field("token_digest", &"<redacted>")
            .field("raft_id", &self.raft_id)
            .field("node_id", &self.node_id)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuedJoinToken {
    pub token: String,
    pub expires_at: i64,
    pub raft_id: u64,
}

impl std::fmt::Debug for IssuedJoinToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IssuedJoinToken")
            .field("token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .field("raft_id", &self.raft_id)
            .finish()
    }
}

/// One issued, unused join token as the settings list shows it. Times are
/// Unix milliseconds, as everywhere in cluster membership.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct OutstandingJoinToken {
    pub fingerprint: String,
    pub raft_id: i64,
    pub role: String,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeRole {
    Voter,
    Learner,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterNodeRecord {
    pub node_id: String,
    /// Actual short machine hostname reported by the node itself.
    pub hostname: String,
    /// Host portion of the advertised cluster API address. Listener ports are
    /// still private; loopback is rendered as `localhost`, not a raw IP.
    pub advertised_host: String,
    pub raft_id: u64,
    /// Durable admission role. A voter keeps this role while Raft temporarily
    /// carries it as a non-voting learner during catch-up.
    pub role: NodeRole,
    /// Whether committed Raft membership currently grants this node a vote.
    /// Kept separate from `role` so a joining voter is not mislabeled as a
    /// permanent learner.
    #[serde(default)]
    pub is_voter: bool,
    pub is_leader: bool,
    pub reachable: bool,
    pub last_seen_at: i64,
    /// A durable removal fence still owns this node. The voter can remain in
    /// Raft membership after a rejected or indeterminate request, so expose
    /// the fence instead of rendering the node as fully operational.
    pub removal_pending: bool,
    /// The binary this node is running *now* has proven the learner protocol,
    /// by writing its capability row inside the same Raft transaction as its
    /// current heartbeat. False here is exactly what blocks activation.
    #[serde(default)]
    pub learner_protocol_ready: bool,
    /// Fresh local quorum/apply proof published by this node. A learner is a
    /// read worker only while this is true; losing the proof removes it from
    /// readiness and placement without changing voter redundancy.
    #[serde(default)]
    pub bounded_read_ready: bool,
    /// Quorum-commit to local-apply gap from this node's own heartbeat.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apply_lag_entries: Option<u64>,
    /// Current unreserved bytes on the authoritative voter filesystem.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub storage_headroom_bytes: Option<u64>,
    /// Durable-write probe plus the voter headroom threshold. Promotion
    /// refuses unless this node reports true in a fresh heartbeat.
    #[serde(default)]
    pub voter_storage_ready: bool,
    /// A replicated request is keeping this node out of new work while its
    /// existing node-local sessions drain.
    #[serde(default)]
    pub maintenance: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maintenance_requested_at: Option<i64>,
    /// The target process has observed the fence in local applied state.
    #[serde(default)]
    pub maintenance_acknowledged: bool,
    /// Raft-facing preconditions are satisfied. Media-session drain remains a
    /// separate preflight exposed by the cluster media directory.
    #[serde(default)]
    pub maintenance_ready: bool,
    /// Live replicated leases owned by this node. Maintenance waits for this
    /// to reach zero; it never terminates a household stream implicitly.
    #[serde(default)]
    pub active_media_sessions: usize,
}

/// Capacity and quorum are deliberately separate arithmetic. A replicated
/// learner adds one recoverable copy and possibly one ready read/media worker;
/// it does not increase the number of failures the voter set tolerates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterCapacityStatus {
    pub voting_nodes: usize,
    pub voting_quorum: usize,
    pub voting_failure_tolerance: usize,
    pub non_voting_replicas: usize,
    pub ready_read_workers: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterRecoveryStatus {
    /// The roster cannot prove a leader backed by a reachable voter quorum.
    /// This signal never authorizes a consensus-bypassing mutation.
    pub required: bool,
    pub quorum_available: bool,
    pub reachable_voters: usize,
    pub required_voters: usize,
    pub leader_elected: bool,
    pub permanent_majority_loss_supported: bool,
}

/// What protocol range the cluster is on, what this binary can do, and — when
/// the two disagree — which nodes are the reason.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterProtocolStatus {
    /// The range the cluster's replicated features actually require. A node
    /// may participate only if it implements all of it.
    pub active_min: i64,
    pub active_max: i64,
    /// The range this binary implements.
    pub binary_min: i64,
    pub binary_max: i64,
    /// The active range is the learner protocol.
    pub learner_protocol_active: bool,
    /// Active, non-staged nodes whose currently running binary has not proven
    /// the learner protocol. Activation is refused while this is non-empty.
    pub learner_protocol_pending: Vec<String>,
}

/// The outcome of an activation or deactivation request.
///
/// `changed` is what separates "this call moved the cluster" from "the cluster
/// was already there"; both are successes, because these operations are
/// idempotent and an operator retrying after a timeout must not be told the
/// cluster is broken.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolChange {
    pub changed: bool,
    pub protocol: ClusterProtocolStatus,
}

/// Internal addressing paired with the privacy-safe health projection.
/// This type is never serialized by the public membership API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityPeer {
    pub node_id: String,
    pub raft_id: u64,
    pub http_base: Option<String>,
    pub reachable: bool,
}

/// Route-scoped proof that one live voter requested another voter's activity
/// projection. Naming both ends prevents a captured proof from being replayed
/// against every daemon in the cluster.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityPeerAuth {
    pub node_id: String,
    pub target_node_id: String,
    pub timestamp_ms: i64,
    pub signature: String,
}

/// Short-lived proof over an exact internal HTTP request.
///
/// The signed message binds method, normalized route, and the SHA-256 of the
/// raw body as well as both node identities. Household credentials never
/// authorize this envelope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InternalPeerAuth {
    pub node_id: String,
    pub target_node_id: String,
    pub timestamp_ms: i64,
    pub nonce: String,
    pub signature: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClusterAvailability {
    SingleNode,
    DegradedReconfiguration,
    HighAvailability,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MembershipStatus {
    /// The node that produced this roster. Destructive local actions bind to
    /// this value so a load balancer cannot move a confirmed leave to a
    /// different backend.
    pub local_node_id: String,
    pub availability: ClusterAvailability,
    pub nodes: Vec<ClusterNodeRecord>,
    /// The one canonical lag answer introduced by #233.
    pub replication: ReplicationStatus,
    /// Explicit capacity-versus-redundancy arithmetic for clients that should
    /// not infer either quantity from the length of `nodes`.
    pub capacity: ClusterCapacityStatus,
    /// The cluster's active protocol range and this binary's support for it.
    pub protocol: ClusterProtocolStatus,
    pub recovery: ClusterRecoveryStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PassiveMembershipMetricsView {
    pub replicated: bool,
    pub valid: bool,
    pub age_seconds: Option<u64>,
    pub errors: u64,
    pub sample: Option<MembershipMetricsSample>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MembershipMetricsSample {
    pub voters: u64,
    pub learners: u64,
    pub heartbeat_fresh_voters: u64,
    pub heartbeat_stale_voters: u64,
    pub removals_pending: u64,
    pub local_is_voter: bool,
}

#[derive(Clone)]
pub struct ClockPeerRoster {
    pub membership: Option<ClockMembershipIdentity>,
    pub peers: Vec<ActivityPeer>,
}

/// Exact local applied membership and current leadership for a causal clock
/// observation. Desired startup roles and replicated heartbeat rows are not
/// authority for this identity. Reading it performs no IO or await.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClockLeadershipIdentity {
    pub membership: ClockMembershipIdentity,
    pub current_term: u64,
    pub current_leader: Option<u64>,
}

/// Server-derived membership inputs for a Source admission write. There is no
/// wire decoder or caller-supplied roster constructor. This observation alone
/// never authorizes allocation: its closed guard must run in the mutation.
#[cfg(feature = "hiqlite-store")]
#[derive(Clone)]
pub struct SourceAdmissionMembers {
    pub(super) members_json: String,
    pub(super) local_raft_id: u64,
    pub(super) membership_log_json: String,
    pub(super) query_at_ms: i64,
    pub(super) completed_at_ms: i64,
    pub(super) newest_heartbeat_ms: i64,
    pub(super) membership_generation: i64,
    pub(super) purpose_master_fingerprint: Option<String>,
}

/// Opaque current roster for outer-ingress custody, independent of Source
/// principal installation and Source purpose-key factory readiness.
#[cfg(feature = "hiqlite-store")]
#[derive(Clone)]
pub struct IngressCustodyMembers {
    pub(super) members: SourceAdmissionMembers,
}

/// How one cache-admin exclusion fared inside its caller's admission deadline.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CacheAdminExclusionAdmission {
    /// This exact claim holds the cluster-wide exclusion.
    Acquired,
    /// Another claim (another node's sign-out) held the exclusion until the
    /// deadline; nothing of this caller's claims landed.
    DeadlinePassed,
}

/// Short-lived proof that one admitted voter requested a node-local artwork
/// file. The shared API secret signs this shape but never crosses the public
/// HTTP listener; a captured proof expires after one minute and names exactly
/// one filename.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtworkPeerAuth {
    pub node_id: String,
    pub timestamp_ms: i64,
    pub signature: String,
}

/// Exact claim identity for the one cluster-wide planned-outage slot.
///
/// Callers cannot construct one directly. A prepared value does not by itself
/// prove that the replicated compare-and-swap committed; it lets the caller
/// retain the exact cleanup identity across that asynchronous commit attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClusterOperationLease {
    pub(super) node_id: String,
    pub(super) operation: &'static str,
    pub(super) claim_id: String,
    pub(super) expires_at_unix_ms: i64,
}

/// Exact replicated membership exclusion for one cache-admin credential
/// mutation. The embedded Store claim is intentionally opaque to the daemon:
/// only a committed lease can make a clustered credential statement change
/// rows, and an ambiguous exact release advances the bounded anti-replay
/// expiration watermark past this attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheAdminRevocationLease {
    pub(super) node_id: String,
    pub(super) claim: CacheAdminMutationClaim,
    pub(super) expires_at_unix_ms: i64,
    /// The requested exclusion duration, so a refused claim can be replaced.
    pub(super) duration: Duration,
    // Starts conservative so cancellation while the first acquire is awaiting
    // a response retains a receipt. Only a definitive first response can
    // prove that no older acquire request remains capable of arriving later.
    pub(super) retain_release_receipt: bool,
}

/// Result of one exact planned-outage cleanup submission. A disconnected
/// response is deliberately not converted into a generic membership error:
/// the daemon owns the one coalesced, shutdown-aware retry loop and must keep
/// the local fence closed until a definitive response arrives.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClusterOperationCleanupOutcome {
    Confirmed,
    Ambiguous,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CacheAdminRevocationCleanupOutcome {
    Confirmed,
    Ambiguous,
}

/// Fencing proof for one leader-arbitrated source repair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtworkRepairClaim {
    pub(super) deadline: Instant,
    pub(super) fence: ArtworkRepairFence,
}

impl ArtworkRepairClaim {
    /// Receiver-local deadline for the side effect. Time spent obtaining the
    /// replicated fence consumes the lease.
    #[must_use]
    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    /// Replicated proof every provider mutation must compare atomically.
    #[must_use]
    pub fn fence(&self) -> &ArtworkRepairFence {
        &self.fence
    }
}

impl ClusterOperationLease {
    /// A fresh exact claim identity for `operation` on `node_id`. Pure: it
    /// reads the clock and draws an id, and commits nothing; a standalone
    /// node holds it for its local fence alone.
    pub(super) fn prepare(
        node_id: &str,
        operation: &'static str,
        duration: Duration,
    ) -> Result<Self, MembershipError> {
        let now = unix_ms()?;
        let lease_duration = duration.saturating_add(CLUSTER_OPERATION_LEASE_EXPIRY_GRACE);
        let duration_ms = i64::try_from(lease_duration.as_millis()).unwrap_or(i64::MAX);
        Ok(Self {
            node_id: node_id.to_owned(),
            operation,
            claim_id: uuid::Uuid::new_v4().to_string(),
            expires_at_unix_ms: now.saturating_add(duration_ms),
        })
    }

    /// The restart claim identity, prepared before any cancellable work.
    pub fn restart_preparation(node_id: &str, duration: Duration) -> Result<Self, MembershipError> {
        Self::prepare(node_id, "restart", duration)
    }

    /// The maintenance claim identity, prepared before any cancellable work.
    pub fn maintenance_preparation(
        node_id: &str,
        duration: Duration,
    ) -> Result<Self, MembershipError> {
        Self::prepare(node_id, "maintenance", duration)
    }
}

impl ClusterOperationLease {
    /// Trusted Store projection only. The value can be merely prepared: a
    /// Store snapshot must still prove the exact committed, unreleased row.
    /// This identity never proves native closure or grants restart permission.
    #[cfg(feature = "hiqlite-store")]
    pub(crate) fn adaptive_outage_identity(&self) -> (&str, &str, &str, i64) {
        (
            &self.node_id,
            self.operation,
            &self.claim_id,
            self.expires_at_unix_ms,
        )
    }

    /// Necessary freshness check for a fenced inventory snapshot. This is not
    /// commit proof: the Store must still compare the exact durable row and
    /// the daemon must retain/recheck its original local drain token.
    #[cfg(feature = "hiqlite-store")]
    pub(crate) fn adaptive_inventory_unix_ms(&self) -> Result<i64, MembershipError> {
        let now = unix_ms()?;
        if now <= 0 || now >= self.expires_at_unix_ms {
            return Err(MembershipError::ClusterOperationPending);
        }
        Ok(now)
    }

    /// Bound a process-local admission fence by both the requested operator
    /// window and the already-committed replicated expiry. Time spent waiting
    /// for consensus consumes the lease instead of moving this deadline.
    #[must_use]
    pub fn preparation_expiry_unix_ms(&self, requested: Duration) -> Option<u64> {
        bounded_local_operation_expiry(unix_ms().ok()?, requested, self.expires_at_unix_ms)
    }
}

pub(super) fn bounded_local_operation_expiry(
    now_unix_ms: i64,
    requested: Duration,
    replicated_expiry_unix_ms: i64,
) -> Option<u64> {
    let requested_ms = i64::try_from(requested.as_millis()).unwrap_or(i64::MAX);
    let local_expiry = now_unix_ms
        .saturating_add(requested_ms)
        .min(replicated_expiry_unix_ms);
    (local_expiry > now_unix_ms)
        .then(|| u64::try_from(local_expiry).ok())
        .flatten()
}

impl CacheAdminRevocationLease {
    /// A fresh exact identity for one cache-admin exclusion. Pure, like
    /// [`ClusterOperationLease::prepare`].
    pub fn prepare(node_id: &str, duration: Duration) -> Result<Self, MembershipError> {
        let now = unix_ms()?;
        let lease_duration = duration.saturating_add(CLUSTER_OPERATION_LEASE_EXPIRY_GRACE);
        let duration_ms = i64::try_from(lease_duration.as_millis()).unwrap_or(i64::MAX);
        Ok(Self {
            node_id: node_id.to_owned(),
            claim: CacheAdminMutationClaim::new(uuid::Uuid::new_v4().to_string()),
            expires_at_unix_ms: now.saturating_add(duration_ms),
            duration,
            retain_release_receipt: true,
        })
    }

    #[must_use]
    pub fn mutation_claim(&self) -> &CacheAdminMutationClaim {
        &self.claim
    }

    /// Exact identifier carried by the peer Begin protocol so acknowledgers
    /// can prove this same lease has reached their local applied state.
    #[must_use]
    pub fn claim_id(&self) -> &str {
        self.claim.as_str()
    }
}

const CLUSTER_OPERATION_LEASE_EXPIRY_GRACE: Duration =
    super::timing::membership::CLUSTER_OPERATION_LEASE_EXPIRY_GRACE;

fn unix_ms() -> Result<i64, MembershipError> {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| MembershipError::Internal(error.to_string()))?
        .as_millis();
    i64::try_from(millis).map_err(|_| MembershipError::Internal("clock overflow".to_owned()))
}

/// What a node is called when nothing usable could be derived for it: no
/// reported hostname, no advertised name, and no reverse lookup. It is a
/// sentinel rather than a name, so callers that have a stable identifier of
/// their own are better off showing that instead.
pub const UNKNOWN_HOSTNAME: &str = "unknown-host";

/// Reduce a machine name or FQDN to the short hostname people use at a shell.
/// An IP address is deliberately not accepted as a machine name.
pub(super) fn short_hostname(raw: &str) -> Option<String> {
    let hostname = raw.trim().trim_end_matches('.');
    if hostname.parse::<IpAddr>().is_ok() {
        return None;
    }
    let label = hostname.split('.').next().unwrap_or_default().trim();
    if label.is_empty()
        || label.eq_ignore_ascii_case("localhost")
        || label.eq_ignore_ascii_case(UNKNOWN_HOSTNAME)
        || looks_like_container_id(label)
        || label.chars().any(char::is_control)
    {
        return None;
    }
    Some(label.chars().take(63).collect())
}

/// Docker's default hostname is the container id truncated to twelve hex
/// digits. It is ephemeral runtime plumbing, not a machine name, and should
/// never become the primary identity in the cluster roster.
fn looks_like_container_id(label: &str) -> bool {
    matches!(label.len(), 12 | 64) && label.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// This machine's short hostname: `PLURX_NODE_HOSTNAME` when set, else the OS
/// hostname, reduced to its first label. A container id, an IP address or
/// `localhost` is not a name, so those give `None`.
#[cfg(unix)]
pub fn system_short_hostname() -> Option<String> {
    if let Some(configured) = std::env::var("PLURX_NODE_HOSTNAME")
        .ok()
        .and_then(|hostname| short_hostname(&hostname))
    {
        return Some(configured);
    }
    let mut buffer = [0_u8; 256];
    // SAFETY: `buffer` is writable for exactly the length passed to libc and
    // stays alive until the returned bytes have been copied into a String.
    if unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } != 0 {
        return None;
    }
    let end = buffer
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(buffer.len());
    short_hostname(&String::from_utf8_lossy(&buffer[..end]))
}

#[cfg(not(unix))]
pub fn system_short_hostname() -> Option<String> {
    std::env::var("PLURX_NODE_HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .and_then(|hostname| short_hostname(&hostname))
}

/// Normalize one cluster-internal HTTP origin. Stored endpoints are treated
/// as origins, never as arbitrary URLs: path, query, fragment, and userinfo
/// would make route joining ambiguous or expose authority to another origin.
#[must_use]
pub fn normalize_internal_http_base(value: &str) -> Option<String> {
    let mut url = reqwest::Url::parse(value.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return None;
    }
    url.set_path("");
    Some(url.as_str().trim_end_matches('/').to_owned())
}
