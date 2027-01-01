//! The cluster facade: the one place feature code asks the cluster anything.
//!
//! Build contract: `docs/cluster/CLUSTER-FACADE-BUILD.md` (audit items B1 and
//! B2 of `docs/cluster/CLUSTER-LAYER-AUDIT-2026-11-14.md`).
//!
//! # The six questions
//!
//! Feature code — HLS, Live TV, sharing, jobs, artwork, the UI — asks the
//! cluster six questions, and asks them of `state.cluster`:
//!
//! | Question | Method | Slice |
//! |---|---|---|
//! | May this node serve or commit now? | `authority()` | 1 |
//! | Is this node a voter, a learner, standalone or fenced? | `role()` | 1 |
//! | Who can help, for this purpose? | `peers(purpose)` | 1 |
//! | Read this, applied or linearizable? | `read(class)` | B3, reserved |
//! | Tell me when this table changes | `watch(tables)` | B4 |
//! | Call that peer | `call(peer, ..)` | A5/B5, reserved |
//!
//! The reserved names have no body yet. A feature that needs one of them
//! today uses the existing route and is counted by the census below.
//!
//! # Two backends
//!
//! A standalone node answers through the `Local` backend: authority always
//! held, standing `Standalone`, no peers, and every membership question
//! answered locally or refused with `MembershipError::Unavailable`, as an
//! unreplicated membership manager answered. An explicitly configured
//! cluster answers through the `Raft` backend, which exists only in a build
//! with the `cluster` feature (`CLUSTER-FACADE-BUILD.md` §11).
//!
//! # Who may touch the raw parts
//!
//! The `membership`, `replication` and `serving` handles, the Raft metrics
//! types, `hiqlite::` and `PeerTransport::new` belong to this module, the
//! serving fence and the peer transport. Every other production file is
//! counted by `cluster_census`: its reach-arounds are pinned per file and
//! per class, a new one fails the census, and the total (`CEILING`) may only
//! shrink (`tests/operations/test_cluster_facade_ratchet.py`). A file whose
//! count falls must lower its pin in the same change.
//!
//! # Staleness
//!
//! `peers()` answers from this node's applied replica: never ahead of what
//! it has applied, behind the leader by its apply lag. It does not consult
//! the serving fence, as the rosters it replaces did not — a node without a
//! serving proof still needs its roster to render status and to recover.
//! Callers that place work already hold `authority()`. Reachability and
//! progress freshness are functions of the clock, so they are evaluated at
//! every call, also on a cached roster.
//!
//! # What stays linearizable
//!
//! These are never `peers()`; each becomes an explicit facade method in a
//! later slice: the cache-admin revocation roster, the clock rosters, every
//! internal-peer authorizer, `local_node_is_active_voter`, the learner branch
//! of job execution, maintenance reconciliation, the sharing member and
//! custody observations, and every membership mutation.

#[cfg(feature = "cluster")]
use plurx_core::cluster::membership::directory::{
    roster_now, AppliedStanding, RosterDirectory, RosterSnapshot,
};
#[cfg(feature = "cluster")]
use plurx_core::cluster::membership::MembershipManager;
use plurx_core::cluster::membership_types::{
    ActivityPeer, LocalServingRole, MembershipError, PeerDirectoryReadCounts,
};
use plurx_core::cluster::replication_status::{
    PassiveRaftMetricsView, SnapshotTransportStatus, WalStatusSnapshot,
};

use crate::serving_fence::{ServingAuthority, ServingFence};

/// Answer from whichever backend serves a facade. The `raft(..)` pattern
/// binds the [`Raft`] backend; the `local(..)` arm is what a standalone node
/// answers, and `unavailable` is the local refusal an unreplicated membership
/// always gave. A build without `cluster` compiles the local arm alone, so
/// nothing a standalone node runs can reach a Raft mechanism.
macro_rules! by_backend {
    ($backend:expr, raft($raft:pat) => $raft_answer:expr, unavailable $(,)?) => {
        by_backend!(
            $backend,
            raft($raft) => $raft_answer,
            local(_) => Err(
                plurx_core::cluster::membership_types::MembershipError::Unavailable
            ),
        )
    };
    ($backend:expr, raft($raft:pat) => $raft_answer:expr, local($local:pat) => $local_answer:expr $(,)?) => {
        match $backend {
            #[cfg(feature = "cluster")]
            $crate::cluster::Backend::Raft($raft) => $raft_answer,
            $crate::cluster::Backend::Local($local) => $local_answer,
        }
    };
}

mod operations {
    //! Typed administrative capabilities of the cluster facade.
    //!
    //! These delegates keep the existing mutation, refusal and freshness rules.
    //! Request-specific ownership and admission ordering stays with its current
    //! caller until the complete operation migration is qualified.

    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    use plurx_core::cluster::replica_check::StoredCheck;

    use super::Purpose;
    use crate::serving_fence::{OwnedWorkInventory, PlannedOutageFenceToken, RestartDrainStatus};
    use plurx_core::cluster::clock::ClusterClockGuard;
    #[cfg(feature = "cluster")]
    use plurx_core::cluster::membership::{ClockProtocol, Deployment, MembershipManager};
    use plurx_core::cluster::membership_types::{
        ActivityPeer, CacheAdminExclusionAdmission, CacheAdminRevocationCleanupOutcome,
        CacheAdminRevocationLease, ClockLeadershipIdentity, ClockPeerRoster,
        ClusterOperationCleanupOutcome, ClusterOperationLease, FinalizeJoinRequest,
        InternalPeerAuth, IssuedJoinToken, MembershipError, MembershipStatus, OutstandingJoinToken,
        ProtocolChange, RedeemJoinRequest, ShutdownHandoff,
    };

    /// A control capability over the same mechanisms as the parent facade.
    /// Only the facade constructs it; callers receive explicit typed operations.
    #[derive(Clone)]
    pub struct Operations {
        cluster: super::Cluster,
    }

    #[cfg_attr(not(feature = "cluster"), allow(unused_variables))]
    impl Operations {
        pub(super) fn new(cluster: super::Cluster) -> Self {
            Self { cluster }
        }

        pub fn clock(&self) -> ClockOperations {
            self.cluster.clock_operations()
        }

        pub fn revocation(&self) -> RevocationOperations {
            RevocationOperations {
                cluster: self.cluster.clone(),
            }
        }

        pub async fn issue_voter_token(
            &self,
            ttl: Duration,
        ) -> Result<IssuedJoinToken, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.issue_token(ttl).await,
                unavailable)
        }
        pub async fn issue_learner_join(
            &self,
            ttl: Duration,
        ) -> Result<IssuedJoinToken, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.issue_learner_token(ttl).await,
                unavailable)
        }
        /// The replica content checks this node last read; no read happens
        /// here. A standalone node has no other replica to compare with.
        #[must_use]
        pub fn replica_checks(&self) -> Arc<Vec<StoredCheck>> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.last_read_replica_checks(),
                local(_) => Arc::default())
        }
        /// Issued, unused join tokens for the Settings access-token list.
        pub async fn list_issued_join_tokens(
            &self,
        ) -> Result<Vec<OutstandingJoinToken>, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.outstanding_join_tokens().await,
                unavailable)
        }
        /// Withdraw one issued, unused join token by fingerprint.
        pub async fn withdraw_issued_join_token(
            &self,
            fingerprint: &str,
        ) -> Result<bool, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.revoke_join_token(fingerprint).await,
                unavailable)
        }
        pub async fn enable_learner_protocol(&self) -> Result<ProtocolChange, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.activate_learner_protocol().await,
                unavailable)
        }
        pub async fn disable_learner_protocol(&self) -> Result<ProtocolChange, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.deactivate_learner_protocol().await,
                unavailable)
        }
        pub async fn remove_member(
            &self,
            node_id: &str,
        ) -> Result<MembershipStatus, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.remove_node(node_id).await,
                unavailable)
        }
        pub async fn promote_member(
            &self,
            node_id: &str,
        ) -> Result<MembershipStatus, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.promote_learner(node_id).await,
                unavailable)
        }
        pub async fn resume_member(
            &self,
            node_id: &str,
        ) -> Result<MembershipStatus, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.exit_maintenance(node_id).await,
                unavailable)
        }
        pub async fn elect_member(&self) -> Result<MembershipStatus, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.force_election().await,
                unavailable)
        }
        pub async fn leave_member(&self) -> Result<(), MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.leave_node().await,
                unavailable)
        }
        pub async fn redeem_voter(
            &self,
            request: &RedeemJoinRequest,
        ) -> Result<(), MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.redeem(request).await,
                unavailable)
        }
        pub async fn redeem_learner_join(
            &self,
            request: &RedeemJoinRequest,
        ) -> Result<(), MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.redeem_learner(request).await,
                unavailable)
        }
        pub async fn finalize_voter(
            &self,
            request: &FinalizeJoinRequest,
        ) -> Result<(), MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.finalize(request).await,
                unavailable)
        }
        pub async fn finalize_learner_join(
            &self,
            request: &FinalizeJoinRequest,
        ) -> Result<(), MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.finalize_learner(request).await,
                unavailable)
        }

        /// Where a signed-in client can reach this cluster: this node first
        /// when it is a voter, so its caller's output bound never drops it,
        /// then the other voters of [`Purpose::ClientIngress`]. A standalone
        /// node answers none. This node's own standing and origin are in
        /// process, so an unreadable roster costs only the other voters. This
        /// is a routing hint, never mutation or peer-authentication authority.
        pub async fn ingress_targets(&self) -> Vec<IngressNode> {
            let voter = self.cluster.role().standing == super::Standing::Voter;
            let own = by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.client_origin(),
                local(_) => None)
            .filter(|_| voter)
            .map(|url| (url, self.cluster.own_hostname()));
            let peers = self
                .cluster
                .directory()
                .targets(Purpose::ClientIngress)
                .await;
            if own.is_none() && peers.as_ref().is_ok_and(Vec::is_empty) {
                return Vec::new();
            }
            // A name only decorates an origin; without one its host stands in.
            let names = self.cluster.node_names().await.unwrap_or_default();
            ingress_nodes(own, peers, &names)
        }
    }

    /// One origin a household client can use, and the name to show for it.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct IngressNode {
        pub url: String,
        /// The node's short host name, or the origin's host when it has none.
        /// Never a node id.
        pub label: String,
    }

    /// `own` first, then `peers` in roster order. An origin two nodes share (a
    /// common proxy) is listed once: a client could not tell them apart. A
    /// failed roster read is logged and leaves `own` alone.
    pub(super) fn ingress_nodes(
        own: Option<(String, Option<String>)>,
        peers: Result<Vec<ActivityPeer>, MembershipError>,
        names: &BTreeMap<String, String>,
    ) -> Vec<IngressNode> {
        let peers = peers.unwrap_or_else(|error| {
            tracing::warn!(
                code = error.code(),
                "cluster roster is unreadable; clients are told only about this node"
            );
            Vec::new()
        });
        let peers = peers.into_iter().filter_map(|peer| {
            let label = names.get(&peer.node_id).cloned();
            peer.http_base.map(|url| (url, label))
        });
        let mut nodes = Vec::<IngressNode>::new();
        for (url, label) in own.into_iter().chain(peers) {
            if nodes.iter().any(|node| node.url == url) {
                continue;
            }
            let label = label
                .or_else(|| {
                    let origin = reqwest::Url::parse(&url).ok()?;
                    origin.host_str().map(str::to_owned)
                })
                .unwrap_or_else(|| url.clone());
            nodes.push(IngressNode { url, label });
        }
        nodes
    }

    /// Clock authority also exists during startup, before the full application.
    /// A clone retains the original clock guard and membership identity.
    #[derive(Clone)]
    pub struct ClockOperations {
        arm: ClockArm,
    }

    #[derive(Clone)]
    enum ClockArm {
        /// A standalone node: its own guard, never enforced, and no peer to
        /// observe or answer.
        Local(Arc<ClusterClockGuard>),
        #[cfg(feature = "cluster")]
        Raft {
            manager: MembershipManager,
            protocol: ClockProtocol,
        },
    }

    impl ClockOperations {
        /// Clock bootstrap uses the same pooled transport before AppState exists.
        pub fn calls(&self) -> super::calls::PeerTransport {
            match &self.arm {
                ClockArm::Local(guard) => super::calls::PeerTransport::local(Arc::clone(guard)),
                #[cfg(feature = "cluster")]
                ClockArm::Raft { manager, .. } => super::calls::PeerTransport::new(manager.clone()),
            }
        }
        #[cfg(feature = "cluster")]
        pub(super) fn new(manager: MembershipManager) -> Self {
            Self {
                arm: ClockArm::Raft {
                    protocol: manager.cluster_access().clock_protocol(),
                    manager,
                },
            }
        }
        pub(super) fn local(guard: Arc<ClusterClockGuard>) -> Self {
            Self {
                arm: ClockArm::Local(guard),
            }
        }

        pub fn guard(&self) -> Arc<ClusterClockGuard> {
            match &self.arm {
                ClockArm::Local(guard) => Arc::clone(guard),
                #[cfg(feature = "cluster")]
                ClockArm::Raft { protocol, .. } => protocol.guard(),
            }
        }

        pub fn same_source(&self, other: &Self) -> bool {
            Arc::ptr_eq(&self.guard(), &other.guard())
        }

        pub fn leadership(&self) -> Option<ClockLeadershipIdentity> {
            match &self.arm {
                ClockArm::Local(_) => None,
                #[cfg(feature = "cluster")]
                ClockArm::Raft { protocol, .. } => protocol.leadership(),
            }
        }

        pub fn clustered(&self) -> bool {
            match &self.arm {
                ClockArm::Local(_) => false,
                #[cfg(feature = "cluster")]
                ClockArm::Raft { protocol, .. } => {
                    matches!(protocol.deployment(), Deployment::Replicated)
                }
            }
        }

        pub fn change_source(&self) -> crate::settings_changes::SettingsChangeSource {
            match &self.arm {
                ClockArm::Local(_) => crate::settings_changes::SettingsChangeSource::LocalOnly,
                #[cfg(feature = "cluster")]
                ClockArm::Raft { protocol, .. } => match protocol.changes() {
                    Some(changes) => crate::settings_changes::SettingsChangeSource::Applied(
                        super::AppliedChanges::Clock(changes),
                    ),
                    None => crate::settings_changes::SettingsChangeSource::LocalOnly,
                },
            }
        }

        /// A standalone node's clock roster names no membership and no peer.
        fn local_roster() -> Result<ClockPeerRoster, MembershipError> {
            Ok(ClockPeerRoster {
                membership: None,
                peers: Vec::new(),
            })
        }

        pub async fn roster(&self) -> Result<ClockPeerRoster, MembershipError> {
            match &self.arm {
                ClockArm::Local(_) => Self::local_roster(),
                #[cfg(feature = "cluster")]
                ClockArm::Raft { protocol, .. } => protocol.prove_roster().await,
            }
        }

        pub async fn roster_hint(&self) -> Result<ClockPeerRoster, MembershipError> {
            match &self.arm {
                ClockArm::Local(_) => Self::local_roster(),
                #[cfg(feature = "cluster")]
                ClockArm::Raft { protocol, .. } => protocol.applied_hint().await,
            }
        }

        #[cfg_attr(not(feature = "cluster"), allow(unused_variables))]
        pub async fn roster_after_auth(
            &self,
            auth: &InternalPeerAuth,
        ) -> Result<ClockPeerRoster, MembershipError> {
            match &self.arm {
                ClockArm::Local(_) => Err(MembershipError::Unavailable),
                #[cfg(feature = "cluster")]
                ClockArm::Raft { protocol, .. } => protocol.after_authenticated_request(auth).await,
            }
        }

        #[cfg_attr(not(feature = "cluster"), allow(unused_variables))]
        pub async fn authorize_clock_request(
            &self,
            auth: &InternalPeerAuth,
            method: &str,
            path: &str,
            body: &[u8],
        ) -> Result<bool, MembershipError> {
            super::calls::observe_authorization(match &self.arm {
                ClockArm::Local(_) => Err(MembershipError::Unavailable),
                #[cfg(feature = "cluster")]
                ClockArm::Raft { protocol, .. } => {
                    protocol.authorize_request(auth, method, path, body).await
                }
            })
        }

        #[cfg_attr(not(feature = "cluster"), allow(unused_variables))]
        pub fn request_still_fresh(
            &self,
            auth: &InternalPeerAuth,
        ) -> Result<bool, MembershipError> {
            match &self.arm {
                ClockArm::Local(_) => Err(MembershipError::Unavailable),
                #[cfg(feature = "cluster")]
                ClockArm::Raft { protocol, .. } => protocol.request_still_fresh(auth),
            }
        }

        #[cfg_attr(not(feature = "cluster"), allow(unused_variables))]
        pub fn sign_clock_reply(
            &self,
            target: &str,
            nonce: &str,
            path: &str,
            response: &[u8],
        ) -> Result<String, MembershipError> {
            match &self.arm {
                ClockArm::Local(_) => Err(MembershipError::Unavailable),
                #[cfg(feature = "cluster")]
                ClockArm::Raft { protocol, .. } => {
                    protocol.sign_reply(target, nonce, path, response)
                }
            }
        }
    }

    /// Exact claim-bound revocation authority; never a cached directory roster.
    #[derive(Clone)]
    pub struct RevocationOperations {
        cluster: super::Cluster,
    }

    #[cfg_attr(not(feature = "cluster"), allow(unused_variables))]
    impl RevocationOperations {
        pub fn clustered(&self) -> bool {
            by_backend!(&self.cluster.backend,
                raft(raft) => matches!(
                    raft.access.revocation_exclusion().deployment(),
                    Deployment::Replicated
                ),
                local(_) => false)
        }

        /// A fresh exact claim identity. Pure, so both backends prepare it the
        /// same way; only admitting it needs the replicated exclusion.
        pub fn prepare_exclusion(
            &self,
            node_id: &str,
            duration: Duration,
        ) -> Result<CacheAdminRevocationLease, MembershipError> {
            CacheAdminRevocationLease::prepare(node_id, duration)
        }

        pub async fn admit_exclusion(
            &self,
            lease: &mut CacheAdminRevocationLease,
            deadline: tokio::time::Instant,
        ) -> Result<CacheAdminExclusionAdmission, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.access.revocation_exclusion().admit(lease, deadline).await,
                unavailable)
        }

        pub async fn release_exclusion(
            &self,
            lease: &CacheAdminRevocationLease,
        ) -> Result<CacheAdminRevocationCleanupOutcome, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.access.revocation_exclusion().release(lease).await,
                unavailable)
        }

        pub async fn claim_roster(
            &self,
            claim_id: &str,
        ) -> Result<Vec<ActivityPeer>, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.access.revocation_exclusion().claim_roster(claim_id).await,
                local(_) => Ok(Vec::new()))
        }

        pub async fn blockers(&self) -> Result<Vec<String>, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.access.revocation_exclusion().blockers().await,
                unavailable)
        }

        pub async fn activation_ready(&self) -> Result<bool, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.access.revocation_exclusion().activation_ready().await,
                local(_) => Ok(false))
        }

        pub async fn activated_locally(&self) -> Result<bool, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.access.revocation_exclusion().activated_locally().await,
                local(_) => Ok(false))
        }

        /// No other node can hold an exclusion, so every claim is applied.
        pub async fn claim_applied(&self, claim_id: &str) -> Result<bool, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.access.revocation_exclusion().claim_applied(claim_id).await,
                local(_) => Ok(true))
        }
    }

    #[cfg_attr(not(feature = "cluster"), allow(unused_variables))]
    impl Operations {
        pub fn claim_outage_operation(
            &self,
        ) -> Result<tokio::sync::OwnedMutexGuard<()>, &'static str> {
            self.cluster.fence.try_planned_outage_operation_guard()
        }
        pub async fn claim_outage_cleanup(&self) -> tokio::sync::OwnedMutexGuard<()> {
            self.cluster.fence.planned_outage_cleanup_guard().await
        }
        /// The drain's stop-time leadership handoff: the manager's one
        /// bounded handoff, which writes nothing and never fails. A
        /// standalone node has no Raft leadership to move.
        pub async fn hand_off_leadership_for_stop(&self) -> ShutdownHandoff {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.handoff_for_shutdown().await,
                local(_) => ShutdownHandoff::NotReplicated)
        }
        pub async fn prepare_restart_fence(
            &self,
            expires_at_unix_ms: u64,
        ) -> Option<PlannedOutageFenceToken> {
            self.cluster
                .fence
                .begin_restart_preparation_until(expires_at_unix_ms)
                .await
        }
        pub async fn fence_until_exit(&self) {
            self.cluster.fence.fence_until_exit().await;
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        pub fn native_desktop_outage(&self) -> Option<super::NativeDesktopOutage> {
            by_backend!(&self.cluster.backend,
            raft(_) => None,
            local(local) => local.native.as_ref().map(|native| super::NativeDesktopOutage {
                boot_id: native.source.boot_id(),
                sqlite: native.sqlite.clone(),
            }))
        }

        #[cfg(any(target_os = "linux", target_os = "macos"))]
        pub async fn prepare_desktop_fence(
            &self,
            expires_at_unix_ms: u64,
        ) -> Option<PlannedOutageFenceToken> {
            self.cluster
                .fence
                .begin_desktop_preparation_until(expires_at_unix_ms)
                .await
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        pub async fn commit_desktop_fence(
            &self,
            token: PlannedOutageFenceToken,
            active_sessions: usize,
        ) -> bool {
            self.cluster
                .fence
                .commit_desktop_shutdown(token, active_sessions)
                .await
        }
        pub async fn prepare_maintenance_fence(
            &self,
            expires_at_unix_ms: u64,
        ) -> Option<PlannedOutageFenceToken> {
            self.cluster
                .fence
                .begin_maintenance_preparation_until(expires_at_unix_ms)
                .await
        }
        pub fn retain_outage_fence(&self, token: PlannedOutageFenceToken) {
            self.cluster
                .fence
                .retain_planned_outage_preparation_until_cancelled(token)
        }
        pub fn resolve_outage_release(&self, token: PlannedOutageFenceToken) {
            self.cluster.fence.resolve_planned_outage_release(token)
        }
        pub async fn settle_outage_admissions(
            &self,
            token: PlannedOutageFenceToken,
            shutdown: &tokio_util::sync::CancellationToken,
        ) -> bool {
            self.cluster
                .fence
                .wait_for_restart_admissions_until(token, shutdown)
                .await
        }
        pub async fn cancel_outage_fence(
            &self,
            token: PlannedOutageFenceToken,
            active_sessions: usize,
        ) -> RestartDrainStatus {
            self.cluster
                .fence
                .cancel_planned_outage_preparation(token, active_sessions)
                .await
        }
        pub async fn cancel_restart_fence(
            &self,
            cancellation: PlannedOutageFenceToken,
            active_sessions: usize,
        ) -> RestartDrainStatus {
            self.cluster
                .fence
                .cancel_current_restart_preparation(cancellation, active_sessions)
                .await
        }
        pub async fn cancel_maintenance_fence(&self, active_sessions: usize) -> RestartDrainStatus {
            self.cluster
                .fence
                .cancel_current_maintenance_preparation(active_sessions)
                .await
        }
        /// Fixture view only: production drain answers must include owned
        /// adaptive work through `drain_status_with_owned_work`.
        #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
        pub async fn drain_status(&self, active_sessions: usize) -> RestartDrainStatus {
            self.cluster
                .fence
                .restart_drain_status(active_sessions)
                .await
        }
        pub async fn drain_status_with_owned_work<F, Fut>(
            &self,
            observed_public_sessions: usize,
            snapshot: F,
        ) -> (usize, OwnedWorkInventory, RestartDrainStatus)
        where
            F: FnOnce() -> Fut,
            Fut: std::future::Future<Output = (usize, OwnedWorkInventory)>,
        {
            self.cluster
                .fence
                .restart_drain_status_with_owned_work(observed_public_sessions, snapshot)
                .await
        }
        pub fn retain_restart_cancel(&self) -> PlannedOutageFenceToken {
            self.cluster.fence.retain_restart_cancellation()
        }
        pub async fn current_outage(&self) -> Option<PlannedOutageFenceToken> {
            self.cluster.fence.current_planned_outage().await
        }
        pub async fn outage_is_current(&self, token: PlannedOutageFenceToken) -> bool {
            self.cluster.fence.planned_outage_is_current(token).await
        }
        pub async fn commit_outage_claim(
            &self,
            lease: &ClusterOperationLease,
        ) -> Result<(), MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.commit_cluster_operation_lease(lease).await,
                unavailable)
        }
        pub async fn release_outage_claim(
            &self,
            lease: &ClusterOperationLease,
        ) -> Result<ClusterOperationCleanupOutcome, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.release_cluster_operation_lease(lease).await,
                unavailable)
        }
        pub async fn release_restart_claim(
            &self,
            node_id: &str,
        ) -> Result<ClusterOperationCleanupOutcome, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.release_restart_preparation(node_id).await,
                unavailable)
        }
        pub async fn commit_maintenance(
            &self,
            node_id: &str,
            lease: &ClusterOperationLease,
        ) -> Result<MembershipStatus, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.enter_maintenance(node_id, lease).await,
                unavailable)
        }
        pub async fn reconcile_maintenance(&self) -> Result<bool, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.membership.reconcile_local_maintenance_commit().await,
                unavailable)
        }

        /// The exact restart claim identity. Pure, so both backends prepare
        /// it; a standalone node holds it for its own fence alone.
        pub fn prepare_restart_claim(
            &self,
            node_id: &str,
            duration: Duration,
        ) -> Result<ClusterOperationLease, MembershipError> {
            ClusterOperationLease::restart_preparation(node_id, duration)
        }
        pub fn prepare_maintenance_claim(
            &self,
            node_id: &str,
            duration: Duration,
        ) -> Result<ClusterOperationLease, MembershipError> {
            ClusterOperationLease::maintenance_preparation(node_id, duration)
        }
        pub fn ready(&self) -> bool {
            self.cluster.ready()
        }
        pub fn clustered(&self) -> bool {
            by_backend!(&self.cluster.backend,
                raft(raft) => matches!(raft.access.local().deployment(), Deployment::Replicated),
                local(_) => false)
        }
        pub async fn topology(&self) -> Result<MembershipStatus, MembershipError> {
            self.cluster.membership_status().await
        }
        /// Always fresh: mutation preflight must not use the cached directory.
        pub async fn fresh_targets(&self) -> Result<Vec<ActivityPeer>, MembershipError> {
            by_backend!(&self.cluster.backend,
                raft(raft) => raft.access.administrative().targets().await,
                local(_) => Ok(Vec::new()))
        }
        pub async fn revocation_capable(&self) -> Result<bool, MembershipError> {
            self.cluster.revocation_ready().await
        }
        #[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
        pub fn for_local_fence_test(fence: crate::serving_fence::ServingFence) -> Self {
            Self::new(super::Cluster::local_over(fence))
        }
    }
}
pub use operations::{ClockOperations, IngressNode, Operations, RevocationOperations};

/// Pre-AppState clock authority shares the original manager's guard identity.
#[cfg(feature = "cluster")]
pub fn startup_clock(membership: MembershipManager) -> ClockOperations {
    ClockOperations::new(membership)
}

/// Which mechanism answers the facade's questions
/// (`docs/cluster/CLUSTER-FACADE-BUILD.md` §11).
#[derive(Clone)]
enum Backend {
    /// Standalone: this process is the whole server. It always holds local
    /// serving authority, its standing is [`Standing::Standalone`], it has no
    /// peers, and every peer or membership question is answered locally or
    /// refused with a [`MembershipError`]: the answers an unreplicated
    /// membership manager gave before this backend existed.
    Local(Local),
    /// An explicitly configured cluster: Hiqlite/OpenRaft membership,
    /// replication and the applied mark. Only a `cluster` build has it.
    #[cfg(feature = "cluster")]
    Raft(std::sync::Arc<Raft>),
}

/// The standalone backend's own state: a clock guard that never enforces a
/// peer clock bound, because there is no peer.
#[derive(Clone)]
struct Local {
    native: Option<NativeStorage>,
    clock: std::sync::Arc<plurx_core::cluster::clock::ClusterClockGuard>,
}

#[derive(Clone)]
pub struct NativeStorage {
    source: plurx_core::sharing_source_sessions::LocalSourceAuthority,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    sqlite: std::sync::Weak<plurx_core::store::SqliteStore>,
}

/// Storage proof carried only by the actual native startup, excluding a
/// configured cluster that has fallen back to SQLite recovery.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub struct NativeDesktopOutage {
    boot_id: uuid::Uuid,
    sqlite: std::sync::Weak<plurx_core::store::SqliteStore>,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl NativeDesktopOutage {
    pub fn boot_id(&self) -> uuid::Uuid {
        self.boot_id
    }

    pub async fn adaptive_inventory_is_empty(
        &self,
        node_id: &str,
    ) -> Result<bool, plurx_core::error::StoreError> {
        let sqlite = self.sqlite.upgrade().ok_or_else(|| {
            plurx_core::error::StoreError::Task("native SQLite owner has retired".into())
        })?;
        sqlite.settled_adaptive_inventory_is_empty(node_id).await
    }
}

/// The Raft backend's mechanisms. Nothing outside the facade names them.
#[cfg(feature = "cluster")]
#[derive(Clone)]
struct Raft {
    membership: MembershipManager,
    replication: plurx_core::cluster::migration::status::ReplicationMonitor,
    access: plurx_core::cluster::membership::ClusterAccess,
    mark: Option<hiqlite::AppliedMarkHandle>,
}

/// Boot-time sharing coordination through the manager's original
/// operations; see [`Cluster::sharing_boot`]. A standalone node has no
/// custody peer and no purpose-key roster to coordinate.
pub struct SharingBoot {
    cluster: Cluster,
}

#[cfg_attr(not(feature = "cluster"), allow(unused_variables))]
impl SharingBoot {
    pub fn record_custody_boot(&self, boot: Option<uuid::Uuid>) {
        by_backend!(&self.cluster.backend,
            raft(raft) => raft.membership.set_ingress_custody_boot(boot),
            local(_) => ())
    }

    pub async fn announce_custody_boot(&self) -> Result<(), MembershipError> {
        by_backend!(&self.cluster.backend,
            raft(raft) => raft.membership.publish_ingress_custody_boot().await,
            local(_) => Ok(()))
    }

    pub async fn qualify_purpose_master(
        &self,
        master: std::sync::Arc<plurx_core::secrets::CredentialKey>,
    ) -> Result<(), MembershipError> {
        by_backend!(&self.cluster.backend,
            raft(raft) => raft.membership.prepare_purpose_master(master).await,
            local(_) => Ok(()))
    }

    pub async fn coordinate_purposes(&self) -> Result<(), MembershipError> {
        by_backend!(&self.cluster.backend,
            raft(raft) => raft.membership.coordinate_purpose_keys().await,
            local(_) => Ok(()))
    }
}

/// The selected backend's cluster handles, carried from store selection to
/// composition without being named outside the facade.
pub enum ClusterParts {
    Native(NativeStorage),
    #[cfg(feature = "cluster")]
    SqliteRecovery,
    #[cfg(feature = "cluster")]
    Raft {
        replication: Box<plurx_core::cluster::migration::status::ReplicationMonitor>,
        membership: MembershipManager,
    },
}

impl ClusterParts {
    pub fn native(handle: &plurx_core::storage::NativeStoreHandle) -> Self {
        Self::Native(NativeStorage {
            source: handle.source_authority.clone(),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            sqlite: std::sync::Arc::downgrade(&handle.sqlite),
        })
    }

    /// The parts of `selected`. A SQLite recovery boot has no replicated
    /// membership, so it composes the standalone backend.
    #[cfg(feature = "cluster")]
    pub fn of(selected: &plurx_core::cluster::migration::SelectedStore) -> Self {
        if matches!(
            selected.backend,
            plurx_core::cluster::migration::SelectedBackend::SqliteRecovery
        ) {
            return Self::SqliteRecovery;
        }
        Self::Raft {
            replication: Box::new(selected.replication_monitor()),
            membership: selected.membership_manager(),
        }
    }

    /// Parts a fixture already holds.
    #[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
    pub fn from_handles(
        replication: plurx_core::cluster::migration::status::ReplicationMonitor,
        membership: MembershipManager,
    ) -> Self {
        Self::Raft {
            replication: Box::new(replication),
            membership,
        }
    }

    /// SQLite with an unreplicated membership manager: what unclustered
    /// tests compose when they also drive that manager directly.
    #[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
    pub fn standalone() -> Self {
        Self::from_handles(
            plurx_core::cluster::migration::status::ReplicationMonitor::sqlite(),
            MembershipManager::unavailable(),
        )
    }
}

/// The startup clock observation socket before `AppState` exists:
/// plurx-core hands its observer the manager, and the facade turns it into
/// the clock capability at once.
#[cfg(feature = "cluster")]
pub trait StartupClock: Send + Sync {
    fn start(
        &self,
        clock: ClockOperations,
        node_id: String,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<(), plurx_core::error::StoreError>> + Send + '_,
        >,
    >;
}

/// Adapts a [`StartupClock`] to plurx-core's startup observer.
#[cfg(feature = "cluster")]
pub struct StartupClockAdapter<'a, T: ?Sized>(pub &'a T);

#[cfg(feature = "cluster")]
impl<T: StartupClock + ?Sized> plurx_core::cluster::migration::StartupClockObserver
    for StartupClockAdapter<'_, T>
{
    fn start(
        &self,
        membership: MembershipManager,
        node_id: String,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<(), plurx_core::error::StoreError>> + Send + '_,
        >,
    > {
        self.0.start(startup_clock(membership), node_id)
    }
}

/// The facade. Cheap to clone; clones share one peer directory.
#[derive(Clone)]
pub struct Cluster {
    fence: ServingFence,
    directory: Directory,
    jobs: Jobs,
    backend: Backend,
}

#[cfg_attr(not(feature = "cluster"), allow(unused_variables))]
impl Cluster {
    /// Test-only access to the raw parts, for fixtures that drive the
    /// fence, manager or monitor directly. Not compiled into production.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_fence(&self) -> &ServingFence {
        &self.fence
    }

    #[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
    fn test_raft(&self) -> &Raft {
        match &self.backend {
            Backend::Raft(raft) => raft.as_ref(),
            Backend::Local(_) => panic!("a standalone facade has no Raft backend"),
        }
    }

    #[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
    pub fn test_membership(&self) -> &MembershipManager {
        &self.test_raft().membership
    }

    #[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
    pub fn test_replication(&self) -> &plurx_core::cluster::migration::status::ReplicationMonitor {
        &self.test_raft().replication
    }

    /// This facade with only its replication monitor replaced, for fixtures
    /// that replace it: the fence, manager, directory, jobs and access stay
    /// the ones every subsystem was built with.
    #[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
    pub fn with_replication(
        &self,
        replication: plurx_core::cluster::migration::status::ReplicationMonitor,
    ) -> Self {
        Self {
            backend: Backend::Raft(std::sync::Arc::new(Raft {
                replication,
                ..self.test_raft().clone()
            })),
            ..self.clone()
        }
    }

    /// The same fence and replication monitor over another membership
    /// manager, for fixtures that replace it.
    #[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
    pub fn with_membership(
        &self,
        membership: MembershipManager,
        mark: Option<hiqlite::AppliedMarkHandle>,
    ) -> Self {
        Self::new(
            self.fence.clone(),
            membership,
            self.test_replication().clone(),
            mark,
        )
    }

    /// Compose the facade from the selected backend's parts. A cluster's
    /// fence is built from its replication metrics handle, as
    /// `new_configured` did, and its peer directory stamps with `applied`'s
    /// mark.
    pub fn compose(parts: ClusterParts, applied: &plurx_core::store::AppliedView) -> Self {
        match parts {
            #[cfg(feature = "cluster")]
            ClusterParts::SqliteRecovery => Self::local(),
            ClusterParts::Native(native) => {
                Self::local_over_with_storage(ServingFence::local(), Some(native))
            }
            #[cfg(feature = "cluster")]
            ClusterParts::Raft {
                replication,
                membership,
            } => {
                let fence = ServingFence::new(replication.metrics_handle());
                Self::new(fence, membership, *replication, applied.applied_mark())
            }
        }
    }

    /// Local serving authority without a native storage proof.
    #[cfg(feature = "cluster")]
    pub fn local() -> Self {
        Self::local_over(ServingFence::local())
    }

    /// The standalone facade over `fence`. The fence's restart, maintenance
    /// and desktop drains stay live: a standalone node still drains its
    /// sessions for a planned restart. Its authority never lapses.
    #[cfg(feature = "cluster")]
    pub fn local_over(fence: ServingFence) -> Self {
        Self::local_over_with_storage(fence, None)
    }

    fn local_over_with_storage(fence: ServingFence, native: Option<NativeStorage>) -> Self {
        Self {
            fence,
            directory: Directory::local(),
            jobs: Jobs::local(),
            backend: Backend::Local(Local {
                native,
                clock: std::sync::Arc::new(plurx_core::cluster::clock::ClusterClockGuard::new(
                    false,
                )),
            }),
        }
    }

    /// The facade over this node's fence and manager; `mark` is the applied
    /// mark the peer directory stamps with (`AppliedView::applied_mark`).
    #[cfg(feature = "cluster")]
    pub fn new(
        fence: ServingFence,
        membership: MembershipManager,
        replication: plurx_core::cluster::migration::status::ReplicationMonitor,
        mark: Option<hiqlite::AppliedMarkHandle>,
    ) -> Self {
        let access = membership.cluster_access();
        Self {
            directory: Directory {
                inner: Some(access.directory(mark.clone())),
            },
            jobs: Jobs {
                control: Some(access.jobs()),
            },
            fence,
            backend: Backend::Raft(std::sync::Arc::new(Raft {
                membership,
                replication,
                access,
                mark,
            })),
        }
    }

    /// May this node serve or commit now: the serving fence's authority.
    pub fn authority(&self) -> ServingAuthority {
        self.fence.authority()
    }

    /// Observe serving transitions through the same fence as admission.
    pub fn subscribe_authority(
        &self,
    ) -> tokio::sync::watch::Receiver<crate::serving_fence::ServingState> {
        self.fence.subscribe()
    }

    /// HTTP admission keeps the fence's restart-preparation semantics. The
    /// projected authority has a different admission rule for existing DVR
    /// work, so this must delegate to the fence itself.
    pub async fn try_restart_admission(&self) -> Option<crate::serving_fence::RestartAdmission> {
        self.fence.try_restart_admission().await
    }

    /// Resolves once, with the error, when this node's own database Raft
    /// core has quit on a fatal error; never for an ordinary stop or an
    /// unclustered process. The daemon drains and exits on it.
    pub fn core_failure(&self) -> impl std::future::Future<Output = String> + Send + 'static {
        #[cfg(feature = "cluster")]
        let failure = match &self.backend {
            Backend::Raft(raft) => Some(raft.membership.raft_core_failure()),
            Backend::Local(_) => None,
        };
        async move {
            #[cfg(feature = "cluster")]
            if let Some(failure) = failure {
                return failure.await;
            }
            // A standalone node has no Raft core to fail.
            std::future::pending().await
        }
    }

    /// Start the replication sampler and the fence monitor, in that order,
    /// as the daemon's background start always has. A standalone node has
    /// no replication to sample; its fence monitor still runs.
    pub fn spawn_fence_and_metrics(&self, shutdown: tokio_util::sync::CancellationToken) {
        #[cfg(feature = "cluster")]
        if let Backend::Raft(raft) = &self.backend {
            tokio::spawn(
                raft.replication
                    .clone()
                    .passive_metrics_loop(shutdown.clone().cancelled_owned()),
            );
        }
        tokio::spawn(self.fence.clone().monitor_loop(shutdown));
    }

    /// Advertise media-relay acquisition, then start the membership
    /// heartbeat that publishes it. A standalone node has no roster to
    /// heartbeat into.
    pub fn start_heartbeat_with_relay(&self) {
        #[cfg(feature = "cluster")]
        if let Backend::Raft(raft) = &self.backend {
            raft.membership.register_media_relay_acquisition();
            tokio::spawn(raft.membership.clone().heartbeat_loop());
        }
    }

    /// Compare this node's database with the other nodes' once a day. A
    /// standalone node has no other replica.
    pub fn spawn_replica_checks(&self) {
        #[cfg(feature = "cluster")]
        if let Backend::Raft(raft) = &self.backend {
            tokio::spawn(raft.membership.clone().replica_check_loop());
        }
    }

    /// Answer peers asking whether this node can read a package's source
    /// while a peer is removed. A standalone node has no peer to answer.
    pub fn spawn_source_probe_answers(&self) {
        #[cfg(feature = "cluster")]
        if let Backend::Raft(raft) = &self.backend {
            tokio::spawn(raft.membership.clone().offline_source_probe_loop());
        }
    }

    /// Boot-time sharing coordination: accepted-driver custody and purpose
    /// keys, each the manager's original operation.
    pub fn sharing_boot(&self) -> SharingBoot {
        SharingBoot {
            cluster: self.clone(),
        }
    }

    /// Whether `owner_node_id` advertises media-relay acquisition.
    pub async fn relay_supported_by(&self, owner_node_id: &str) -> Result<bool, MembershipError> {
        by_backend!(&self.backend,
            raft(raft) => raft.membership.media_relay_acquisition_supported(owner_node_id).await,
            local(_) => Ok(false))
    }

    /// Nodes that have not yet taken the current Live TV protocol.
    pub async fn live_tv_pending_nodes(&self) -> Result<Vec<String>, MembershipError> {
        by_backend!(&self.backend,
            raft(raft) => raft.membership.live_tv_protocol_pending_nodes().await,
            local(_) => Ok(Vec::new()))
    }

    pub async fn permits_live_tv_split_ingress(&self) -> Result<bool, MembershipError> {
        by_backend!(&self.backend,
            raft(raft) => raft.membership.live_tv_split_ready().await,
            local(_) => Ok(true))
    }

    /// Whether every active member serves a Plex direct play (T6 slice C).
    pub async fn permits_plex_direct(&self) -> Result<bool, MembershipError> {
        by_backend!(&self.backend,
            raft(raft) => raft.membership.plex_direct_ready().await,
            local(_) => Ok(true))
    }

    /// This node's own hostname, when known.
    pub fn own_hostname(&self) -> Option<String> {
        by_backend!(&self.backend,
            raft(raft) => raft.membership.local_hostname(),
            local(_) => plurx_core::cluster::membership_types::system_short_hostname())
    }

    /// This node's standing and admission, from in-process state only: the
    /// applied Raft membership (the source `local_node_is_committed_voter`
    /// reads) and the two atomics the heartbeat publishes. No IO, no await.
    pub fn role(&self) -> LocalRole {
        by_backend!(&self.backend,
        raft(raft) => {
            let facts = raft.access.local().facts();
            let standing = match facts.standing {
                AppliedStanding::Standalone => Standing::Standalone,
                AppliedStanding::Voter => Standing::Voter,
                AppliedStanding::Learner => Standing::Learner,
                AppliedStanding::Absent => Standing::Absent,
            };
            let admission = if facts.maintenance {
                Admission::Maintenance
            } else if facts.admission == LocalServingRole::Fenced {
                Admission::Fenced
            } else {
                Admission::Open
            };
            LocalRole {
                standing,
                admission,
            }
        },
        local(_) => LocalRole {
            standing: Standing::Standalone,
            admission: Admission::Open,
        })
    }

    /// The heartbeat-published role, preserving its standalone value independently
    /// of the combined standing/maintenance projection in `role()`.
    pub async fn admission_role(&self) -> Result<LocalServingRole, MembershipError> {
        by_backend!(&self.backend,
            raft(raft) => raft.access.local().admission().await,
            local(_) => Ok(LocalServingRole::Unclustered))
    }

    pub fn maintenance_active(&self) -> bool {
        by_backend!(&self.backend,
            raft(raft) => raft.access.local().maintenance_fence(),
            local(_) => false)
    }

    pub fn deployment_enabled(&self, configured: bool) -> bool {
        by_backend!(&self.backend,
            raft(raft) => raft.membership.cluster_enabled(configured),
            local(_) => configured)
    }

    pub fn quorum_managed(&self) -> bool {
        self.fence.is_quorum_managed()
    }
    pub fn ready(&self) -> bool {
        self.fence.is_ready()
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub async fn desktop_admission(&self) -> Option<crate::serving_fence::RestartAdmission> {
        self.fence.try_desktop_http_admission().await
    }

    pub fn http_refusal(&self, path: &str) -> Option<crate::serving_fence::ServingHttpPolicy> {
        self.fence.http_policy(path)
    }

    pub fn clock(&self) -> std::sync::Arc<plurx_core::cluster::clock::ClusterClockGuard> {
        by_backend!(&self.backend,
            raft(raft) => raft.access.clock_protocol().guard(),
            local(local) => std::sync::Arc::clone(&local.clock))
    }

    /// The clock capability over this facade's own guard.
    fn clock_operations(&self) -> ClockOperations {
        by_backend!(&self.backend,
            raft(raft) => ClockOperations::new(raft.membership.clone()),
            local(local) => ClockOperations::local(std::sync::Arc::clone(&local.clock)))
    }

    /// Fresh confirmations keep the existing metrics and consistent removal
    /// checks. Directory projections never grant this authority. A
    /// standalone node is no cluster's voter or member.
    pub async fn confirm_active_voter(&self) -> Result<bool, MembershipError> {
        by_backend!(&self.backend,
            raft(raft) => raft.access.active_voter_authority().confirm().await,
            unavailable)
    }
    pub async fn confirm_voter(&self) -> Result<bool, MembershipError> {
        by_backend!(&self.backend,
            raft(raft) => raft.access.local().committed().await.map(|observed| observed.voter),
            unavailable)
    }
    pub async fn confirm_member(&self) -> Result<bool, MembershipError> {
        by_backend!(&self.backend,
            raft(raft) => raft.access.local().committed().await.map(|observed| observed.member),
            unavailable)
    }

    pub async fn singleton_jobs_allowed(&self) -> bool {
        plurx_core::cluster::coordination::ClusterJobAuthority::may_run_cluster_jobs(&self.jobs)
            .await
    }
    pub async fn job_allowed(&self, kind: plurx_core::store::background_jobs::JobKind) -> bool {
        use plurx_core::cluster::coordination::ClusterJobAuthority;
        self.jobs.may_execute_job(kind).await
    }

    pub async fn membership_status(
        &self,
    ) -> Result<plurx_core::cluster::membership_types::MembershipStatus, MembershipError> {
        by_backend!(&self.backend,
            raft(raft) => raft.access.administrative().topology().await,
            unavailable)
    }
    /// The node the roster currently names as Raft leader, for display.
    /// `None` when unclustered, when the roster cannot be read, or during an
    /// election. Never an authority: nothing may be decided from it.
    pub async fn leader_node_id(&self) -> Option<String> {
        self.membership_status()
            .await
            .ok()?
            .nodes
            .into_iter()
            .find(|node| node.is_leader)
            .map(|node| node.node_id)
    }
    pub async fn replication_status(
        &self,
    ) -> plurx_core::cluster::replication_status::ReplicationStatus {
        by_backend!(&self.backend,
        raft(raft) => raft.replication.status().await,
        local(_) => plurx_core::cluster::replication_status::ReplicationStatus::single_node(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)),
        ))
    }
    pub async fn node_names(
        &self,
    ) -> Result<std::collections::BTreeMap<String, String>, MembershipError> {
        by_backend!(&self.backend,
            raft(raft) => raft.access.names().node_names().await,
            local(_) => Ok(std::collections::BTreeMap::new()))
    }
    /// No other node can hold a cached admin credential, so revocation is
    /// always ready and never needs the replicated exclusion.
    pub async fn revocation_ready(&self) -> Result<bool, MembershipError> {
        by_backend!(&self.backend,
            raft(raft) => raft.membership.cache_admin_revocation_ready().await,
            local(_) => Ok(true))
    }
    pub async fn revocation_activated(&self) -> Result<bool, MembershipError> {
        by_backend!(&self.backend,
            raft(raft) => raft.membership.cache_admin_revocation_activated_locally().await,
            local(_) => Ok(false))
    }
    pub async fn source_layout_available(&self) -> Result<bool, MembershipError> {
        by_backend!(&self.backend,
            raft(raft) => raft.membership.source_layout_ready().await,
            local(local) => Ok(local.native.is_some()))
    }

    /// The native Source boot also owns the in-process driver registry.
    /// Whether store selection composed the standalone backend.
    #[cfg(any(test, feature = "test-support"))]
    pub fn uses_local_backend(&self) -> bool {
        matches!(self.backend, Backend::Local(_))
    }

    pub fn native_source_boot(&self) -> Option<uuid::Uuid> {
        by_backend!(&self.backend,
            raft(_) => None,
            local(local) => local.native.as_ref().map(|native| native.source.boot_id()))
    }

    /// Preserve the existing roster result types at protocol boundaries while
    /// all purposes share the same stamped directory.
    pub async fn operation_targets(&self) -> Result<Vec<ActivityPeer>, MembershipError> {
        self.directory.targets(Purpose::Operations).await
    }
    pub async fn media_targets(&self) -> Result<Vec<ActivityPeer>, MembershipError> {
        self.directory.targets(Purpose::MediaWorkers).await
    }
    pub async fn voter_targets(&self) -> Result<Vec<ActivityPeer>, MembershipError> {
        self.directory.targets(Purpose::Voters).await
    }
    pub fn artwork(&self) -> Artwork {
        Artwork {
            cluster: self.clone(),
        }
    }
    pub fn observations(&self) -> Observations {
        Observations {
            cluster: self.clone(),
        }
    }

    /// Arm before observing the tables. This wake is advisory, not authority;
    /// unknown tables and unavailable images retain conservative polling, as
    /// does a standalone node, which has no applied mark.
    pub fn watch(&self, tables: &[&str]) -> plurx_core::store::TableWatch {
        by_backend!(&self.backend,
            raft(raft) => plurx_core::store::TableWatch::from_applied_mark(raft.mark.as_ref(), tables),
            local(_) => plurx_core::store::TableWatch::Interval)
    }

    /// Wake on a local membership-capability apply or image replacement.
    /// A remote-only Store, and a standalone node, have no applied event to
    /// subscribe to.
    pub fn ingress_boot_watch(&self) -> Option<IngressBootWatch> {
        by_backend!(&self.backend,
            raft(raft) => {
                let mark = raft.mark.as_ref()?;
                Some(IngressBootWatch {
                    watch: mark.watch(&[mark.slot("cluster_node_capabilities")?]),
                })
            },
            local(_) => None)
    }

    pub async fn local_source_ingress_boots(
        &self,
    ) -> Result<Vec<(String, String)>, MembershipError> {
        by_backend!(&self.backend,
            raft(raft) => raft.membership.observed_local_ingress_boots().await,
            unavailable)
    }

    /// Change notification over the same local applied membership as role().
    pub fn standing_watch(&self) -> StandingWatch {
        // Subscribe before sampling so a transition cannot fall between them.
        #[cfg(feature = "cluster")]
        let changes = match &self.backend {
            Backend::Raft(raft) => raft.membership.local_db_raft_metrics(),
            Backend::Local(_) => None,
        };
        StandingWatch {
            cluster: self.clone(),
            #[cfg(feature = "cluster")]
            changes,
            #[cfg(feature = "cluster")]
            last: self.role().standing,
            #[cfg(feature = "cluster")]
            ended: false,
        }
    }

    /// Who can help, for `purpose`; see [`Directory::peers`].
    pub async fn peers(&self, purpose: Purpose) -> Result<Peers, ClusterError> {
        self.directory.peers(purpose).await
    }

    pub fn sharing(&self) -> Sharing {
        Sharing {
            cluster: self.clone(),
        }
    }
    pub fn source_members(&self) -> SourceMembers {
        SourceMembers {
            cluster: self.clone(),
        }
    }
    pub fn receiver_members(&self) -> ReceiverMembers {
        ReceiverMembers {
            cluster: self.clone(),
        }
    }
    pub fn plex_members(&self) -> PlexMembers {
        PlexMembers {
            cluster: self.clone(),
        }
    }
    pub fn authentication(&self) -> calls::PeerAuthentication {
        by_backend!(&self.backend,
            raft(raft) => calls::PeerAuthentication::new(raft.membership.clone()),
            local(local) => calls::PeerAuthentication::local(std::sync::Arc::clone(&local.clock)))
    }
    /// Retained restart admission uses the fence's expires-at predicate,
    /// which intentionally differs from projected authority admission.
    pub fn restart_admissions(&self) -> RestartAdmissions {
        RestartAdmissions {
            fence: self.fence.clone(),
        }
    }
    pub fn starts_mutable_media(method: &str, path: &str) -> bool {
        ServingFence::starts_mutable_media(method, path)
    }

    /// Preserve the fence's exact new-media admission, not a cached verdict.
    pub async fn admitting_new_media(&self) -> bool {
        self.fence.accepting_new_media().await
    }
    pub async fn media_targets_for_route(
        &self,
        allow_learners: bool,
    ) -> Result<Vec<ActivityPeer>, MembershipError> {
        self.directory.media_targets_for_route(allow_learners).await
    }

    /// An owned bounded peer-call capability over this manager's shared pool.
    /// A standalone node's transport has no peer to call: every request is
    /// refused locally before anything is sent.
    pub fn calls(&self) -> calls::PeerTransport {
        by_backend!(&self.backend,
            raft(raft) => calls::PeerTransport::new(raft.membership.clone()),
            local(local) => calls::PeerTransport::local(std::sync::Arc::clone(&local.clock)))
    }

    /// Typed control over this facade's existing mechanisms.
    pub fn operations(&self) -> Operations {
        Operations::new(self.clone())
    }

    /// Existing fresh job authority and reconciliation evidence.
    pub fn jobs(&self) -> &Jobs {
        &self.jobs
    }

    /// The shared directory, for a subsystem that keeps its own handle.
    pub fn directory(&self) -> Directory {
        self.directory.clone()
    }
}

/// Fresh job authority and reconciliation evidence: the core's job control in
/// a cluster. A standalone node runs every job itself and reconciles against
/// itself alone.
#[derive(Clone)]
pub struct Jobs {
    #[cfg(feature = "cluster")]
    control: Option<plurx_core::cluster::membership::JobControl>,
}

impl Jobs {
    fn local() -> Self {
        Self {
            #[cfg(feature = "cluster")]
            control: None,
        }
    }

    pub fn clustered(&self) -> bool {
        #[cfg(feature = "cluster")]
        if let Some(control) = &self.control {
            return control.clustered();
        }
        false
    }

    pub async fn reconciliation_members(
        &self,
        local: &str,
    ) -> Result<std::collections::BTreeSet<String>, MembershipError> {
        #[cfg(feature = "cluster")]
        if let Some(control) = &self.control {
            return control.reconciliation_members(local).await;
        }
        Ok(std::collections::BTreeSet::from([local.to_owned()]))
    }

    /// Artifact placement retains stale/unreachable members; callers apply
    /// their own existing reachability and endpoint requirements.
    pub async fn artifact_workers(&self) -> Result<Vec<ActivityPeer>, MembershipError> {
        #[cfg(feature = "cluster")]
        if let Some(control) = &self.control {
            return control.artifact_workers().await;
        }
        Ok(Vec::new())
    }
}

#[async_trait::async_trait]
impl plurx_core::cluster::coordination::ClusterJobAuthority for Jobs {
    async fn may_run_cluster_jobs(&self) -> bool {
        #[cfg(feature = "cluster")]
        if let Some(control) = &self.control {
            return plurx_core::cluster::coordination::ClusterJobAuthority::may_run_cluster_jobs(
                control,
            )
            .await;
        }
        true
    }

    #[cfg_attr(not(feature = "cluster"), allow(unused_variables))]
    async fn may_execute_job(&self, kind: plurx_core::store::background_jobs::JobKind) -> bool {
        #[cfg(feature = "cluster")]
        if let Some(control) = &self.control {
            return plurx_core::cluster::coordination::ClusterJobAuthority::may_execute_job(
                control, kind,
            )
            .await;
        }
        true
    }
}

/// Applied-index observation retains the original live Raft watch. A
/// standalone build has no applied index to observe and cannot build one.
#[derive(Clone)]
pub enum AppliedChanges {
    #[cfg(feature = "cluster")]
    Local(hiqlite::LocalDbRaftMetrics),
    #[cfg(feature = "cluster")]
    Clock(plurx_core::cluster::membership::ClockChanges),
    #[cfg(not(feature = "cluster"))]
    #[allow(dead_code)] // The standalone representation is uninhabited.
    Never(std::convert::Infallible),
}
impl AppliedChanges {
    pub fn applied_index(&self) -> Option<u64> {
        match self {
            #[cfg(feature = "cluster")]
            Self::Local(metrics) => metrics.snapshot().last_applied_index,
            #[cfg(feature = "cluster")]
            Self::Clock(changes) => changes.applied_index(),
            #[cfg(not(feature = "cluster"))]
            Self::Never(never) => match *never {},
        }
    }
    pub fn live(&self) -> bool {
        match self {
            #[cfg(feature = "cluster")]
            Self::Local(metrics) => metrics.membership_snapshot().running,
            #[cfg(feature = "cluster")]
            Self::Clock(changes) => changes.live(),
            #[cfg(not(feature = "cluster"))]
            Self::Never(never) => match *never {},
        }
    }
    pub async fn changed(&mut self) -> bool {
        match self {
            #[cfg(feature = "cluster")]
            Self::Local(metrics) => metrics.wait_for_change().await,
            #[cfg(feature = "cluster")]
            Self::Clock(changes) => changes.changed().await,
            #[cfg(not(feature = "cluster"))]
            Self::Never(never) => match *never {},
        }
    }
}

/// A wake on a local membership-capability apply or image replacement; see
/// [`Cluster::ingress_boot_watch`]. Only a cluster's applied mark makes one.
pub struct IngressBootWatch {
    #[cfg(feature = "cluster")]
    watch: hiqlite::AppliedWatch,
    #[cfg(not(feature = "cluster"))]
    never: std::convert::Infallible,
}
impl IngressBootWatch {
    pub async fn changed(&self) {
        #[cfg(feature = "cluster")]
        self.watch.changed().await;
        #[cfg(not(feature = "cluster"))]
        match self.never {}
    }
}

/// The replicated database's own backup protocol: an embedded Raft client's
/// applied index, log and snapshot. Only a cluster's store has one; a
/// standalone build cannot build one.
#[cfg(feature = "cluster")]
#[derive(Clone)]
pub struct BackupSource {
    client: hiqlite::Client,
}
#[cfg(feature = "cluster")]
#[derive(Clone, Copy)]
pub struct BackupProgress {
    pub applied: Option<u64>,
    pub last_log: Option<u64>,
    pub snapshot: Option<u64>,
}
#[cfg(feature = "cluster")]
#[derive(Debug)]
pub struct BackupObservationError(String);
#[cfg(feature = "cluster")]
impl std::fmt::Display for BackupObservationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
/// Bootstrap hands only the owned backup protocol to feature code: the
/// selected store's embedded Raft client, when it has one.
#[cfg(feature = "cluster")]
pub fn backup_source(
    selected: &plurx_core::cluster::migration::SelectedStore,
) -> Option<BackupSource> {
    selected
        .local_client()
        .map(|client| BackupSource { client })
}
#[cfg(feature = "cluster")]
impl BackupSource {
    pub fn applied_changes(&self) -> Option<AppliedChanges> {
        self.client
            .local_db_raft_metrics()
            .ok()
            .map(AppliedChanges::Local)
    }
    pub async fn progress(&self) -> Result<BackupProgress, BackupObservationError> {
        let metrics = self
            .client
            .metrics_db()
            .await
            .map_err(|error| BackupObservationError(error.to_string()))?;
        Ok(BackupProgress {
            applied: metrics.last_applied.as_ref().map(|log| log.index),
            last_log: metrics.last_log_index,
            snapshot: metrics.snapshot.as_ref().map(|log| log.index),
        })
    }
    pub async fn commit_anchor(&self) -> Result<u64, plurx_core::error::StoreError> {
        use plurx_core::error::StoreError;
        // This no-row write is forwarded to the leader and acknowledges the
        // committed cut. The caller retains its single absolute lease budget.
        self.client
            .execute_acked(
                "UPDATE settings SET updated_at = updated_at WHERE 0",
                hiqlite::macros::params!(),
            )
            .await
            .map_err(|error| StoreError::Database(format!("anchoring the backup cut: {error}")))?
            .log_index
            .ok_or_else(|| {
                StoreError::Task(
                    "the leader did not report the backup anchor's log index".to_owned(),
                )
            })
    }
    pub async fn trigger_snapshot(&self) -> Result<(), plurx_core::error::StoreError> {
        self.client
            .trigger_local_db_snapshot()
            .await
            .map_err(|error| {
                plurx_core::error::StoreError::Database(format!(
                    "triggering database snapshot: {error}"
                ))
            })
    }
}

/// Owned admission for a subsystem that must retain the exact restart guard.
#[derive(Clone)]
pub struct RestartAdmissions {
    fence: ServingFence,
}
impl RestartAdmissions {
    pub fn try_admit(
        &self,
    ) -> impl std::future::Future<Output = Option<crate::serving_fence::RestartAdmission>> + Send + '_
    {
        self.fence.try_restart_admission()
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_fence(fence: ServingFence) -> Self {
        Self { fence }
    }
}

/// Read-only sharing admission uses the original advisory cache and the
/// same fence epoch; an unreadable floor remains an unreadable observation.
/// A standalone node has no member floor to read.
#[derive(Clone)]
pub struct Sharing {
    cluster: Cluster,
}
impl Sharing {
    pub fn is_clustered(&self) -> bool {
        by_backend!(&self.cluster.backend,
            raft(raft) => matches!(
                raft.access.local().deployment(),
                plurx_core::cluster::membership::Deployment::Replicated
            ),
            local(_) => false)
    }
    #[cfg_attr(
        not(feature = "cluster"),
        allow(clippy::manual_async_fn, unused_variables)
    )]
    pub fn member_floor(
        &self,
        required: plurx_core::cluster::membership_types::SharingMemberFloor,
    ) -> impl std::future::Future<Output = Result<bool, MembershipError>> + Send + '_ {
        // Sample at call creation, just as the original argument expression
        // did before the caller's timeout future was constructed.
        #[cfg(feature = "cluster")]
        let advisory = match &self.cluster.backend {
            Backend::Raft(raft) => Some(
                raft.membership
                    .sharing_member_floor_advisory(required, self.cluster.fence.advisory_epoch()),
            ),
            Backend::Local(_) => None,
        };
        async move {
            #[cfg(feature = "cluster")]
            if let Some(advisory) = advisory {
                return advisory.await;
            }
            Err(MembershipError::Unavailable)
        }
    }
}

/// Reacquire the opaque Source write observation at every proof boundary.
/// This capability retains a source, never a previously observed permission.
/// A native boot offers its owned Source authority. SQLite recovery does
/// not publish one alongside the legacy recovery Store.
#[derive(Clone)]
pub struct SourceMembers {
    cluster: Cluster,
}
impl SourceMembers {
    pub async fn observe(
        &self,
    ) -> Result<Option<plurx_core::sharing_source_sessions::SourceAuthority>, MembershipError> {
        by_backend!(&self.cluster.backend,
            raft(raft) => raft.membership.observe_source_authority().await,
            local(local) => local.native.as_ref().map(|native| plurx_core::sharing_source_sessions::SourceAuthority::Local(native.source.clone())).map(Some).ok_or(MembershipError::Unavailable))
    }
}

/// Receiver custody has a distinct opaque proof from Source admission.
#[derive(Clone)]
pub struct ReceiverMembers {
    cluster: Cluster,
}
impl ReceiverMembers {
    pub async fn observe(
        &self,
    ) -> Result<Option<plurx_core::cluster::membership_types::IngressCustodyMembers>, MembershipError>
    {
        by_backend!(&self.cluster.backend,
            raft(raft) => raft.membership.observe_ingress_custody_members().await,
            // No members to observe: a standalone store registers receiver
            // ingress under its own node and boot guard, with no roster.
            local(_) => Ok(None))
    }
}

/// Every member's Plex source capability, for a guarded Plex write.
#[derive(Clone)]
pub struct PlexMembers {
    cluster: Cluster,
}
impl PlexMembers {
    pub async fn observe(
        &self,
    ) -> Result<Option<plurx_core::plex_source::PlexSourceMembers>, MembershipError> {
        by_backend!(&self.cluster.backend,
            raft(raft) => raft.membership.observe_plex_source_members().await,
            local(_) => Ok(None))
    }
}

/// Existing artwork wire proofs and repair leases. These remain fresh
/// membership operations; the cached artwork roster is only a recovery hint.
/// A standalone node has no peer to prove anything to.
#[derive(Clone)]
pub struct Artwork {
    cluster: Cluster,
}
#[cfg_attr(not(feature = "cluster"), allow(unused_variables))]
impl Artwork {
    pub async fn targets(&self) -> Result<Vec<String>, MembershipError> {
        Ok(self
            .peers()
            .await?
            .into_iter()
            .filter_map(|peer| peer.http_base)
            .collect())
    }

    /// The peers [`Self::targets`] asks, with their node identities, so a
    /// caller can tell which node did not answer.
    pub async fn peers(&self) -> Result<Vec<ActivityPeer>, MembershipError> {
        self.cluster.directory.targets(Purpose::Artwork).await
    }

    pub fn sign(
        &self,
        name: &str,
    ) -> Result<plurx_core::cluster::membership_types::ArtworkPeerAuth, MembershipError> {
        by_backend!(&self.cluster.backend,
            raft(raft) => raft.membership.artwork_peer_auth(name),
            unavailable)
    }
    pub async fn verify(
        &self,
        name: &str,
        proof: &plurx_core::cluster::membership_types::ArtworkPeerAuth,
    ) -> Result<bool, MembershipError> {
        by_backend!(&self.cluster.backend,
            raft(raft) => raft.membership.verify_artwork_peer_auth(name, proof).await,
            unavailable)
    }
    pub async fn claim_repair(
        &self,
        item: i64,
        lease: std::time::Duration,
    ) -> Result<Option<plurx_core::cluster::membership_types::ArtworkRepairClaim>, MembershipError>
    {
        by_backend!(&self.cluster.backend,
            raft(raft) => raft.membership.claim_artwork_source_repair(item, lease).await,
            unavailable)
    }
    pub async fn retire_repair(
        &self,
        fence: &plurx_core::store::ArtworkRepairFence,
    ) -> Result<bool, MembershipError> {
        by_backend!(&self.cluster.backend,
            raft(raft) => raft.membership.retire_artwork_source_repair(fence).await,
            unavailable)
    }
}

/// Plain histogram values, paired with the exact producer bucket bounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadPoolWait {
    pub count: u64,
    pub sum_nanos: u64,
    pub buckets: Vec<(u64, u64)>,
}
#[cfg(feature = "cluster")]
impl From<hiqlite::DbReadPoolWait> for ReadPoolWait {
    fn from(wait: hiqlite::DbReadPoolWait) -> Self {
        Self {
            count: wait.count,
            sum_nanos: wait.sum_nanos,
            buckets: hiqlite::DB_READ_POOL_WAIT_BOUNDS_NANOS
                .into_iter()
                .zip(wait.cumulative_buckets)
                .collect(),
        }
    }
}

/// An already-observed writer reply outcome, with the producer's fixed label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriterReplyObservation {
    pub request: &'static str,
    pub ok: u64,
    pub error: u64,
}
#[cfg(feature = "cluster")]
impl From<hiqlite::DbWriterAbandonedReplies> for WriterReplyObservation {
    fn from(row: hiqlite::DbWriterAbandonedReplies) -> Self {
        Self {
            request: row.request,
            ok: row.ok,
            error: row.error,
        }
    }
}

/// Canonical passive samples without exposing the raw metrics handles to
/// HTTP composition or request attribution. The Raft, WAL, transport and
/// Hiqlite pool samples exist only in a `cluster` build; a standalone node
/// in such a build answers them as an unreplicated store does.
#[derive(Clone)]
pub struct Observations {
    cluster: Cluster,
}
impl Observations {
    #[cfg(feature = "cluster")]
    pub fn append_timing(&self) -> Option<hiqlite::AppendTimingSnapshot> {
        by_backend!(&self.cluster.backend,
            raft(_) => Some(hiqlite::append_timing_observations()),
            local(_) => None)
    }

    pub fn replicated_store_prometheus(&self) -> String {
        #[cfg(feature = "cluster")]
        {
            plurx_core::store::prometheus_store_operations()
                + &plurx_core::cluster::membership::prometheus_cluster_job_authority()
                + &plurx_core::cluster::membership::prometheus_cluster_activity_authority()
        }
        #[cfg(not(feature = "cluster"))]
        String::new()
    }

    /// Correlatable timing signals, not Raft authority or physical delivery evidence.
    #[cfg(feature = "cluster")]
    pub fn timing_prometheus(&self, uptime: std::time::Duration) -> String {
        let Some(append) = self.append_timing() else {
            return String::new();
        };
        let wake = self.cluster.fence.monitor_wake_observation();
        let mut out = format!("# HELP plurx_cluster_timing_epoch_info Process-local timing observation epoch.\n# TYPE plurx_cluster_timing_epoch_info gauge\nplurx_cluster_timing_epoch_info{{epoch=\"{:016x}\"}} 1\nplurx_cluster_timing_uptime_seconds {}\nplurx_cluster_append_observation_evictions_total {}\n", append.process_epoch, uptime.as_secs_f64(), append.evictions);
        for row in append.rows {
            let labels = format!("group=\"db\",stage=\"{}\",local=\"{}\",remote=\"{}\",source=\"{}\",term=\"{}\",endpoint=\"{:016x}\"", row.stage.label(), row.local_node, row.remote_node, row.source_epoch, row.term, row.endpoint_fingerprint);
            for (name, value) in [
                ("samples_total", row.samples as f64),
                ("heartbeats_total", row.heartbeats as f64),
                ("errors_total", row.errors as f64),
                ("gap_samples_total", row.gap_samples as f64),
                ("gap_seconds_sum", row.gap_sum_seconds),
                ("gap_seconds_max", row.gap_max_seconds),
                ("elapsed_seconds_sum", row.elapsed_sum_seconds),
                ("elapsed_seconds_max", row.elapsed_max_seconds),
                ("last_sample_age_seconds", row.since_last_seconds),
            ] {
                out.push_str(&format!(
                    "plurx_cluster_append_observation_{name}{{{labels}}} {value}\n"
                ));
            }
        }
        let labels = format!("source=\"{}\"", wake.instance);
        out.push_str(&format!("plurx_cluster_serving_monitor_wake_samples_total{{{labels}}} {}\nplurx_cluster_serving_monitor_wake_lateness_seconds_sum{{{labels}}} {}\nplurx_cluster_serving_monitor_wake_lateness_seconds_max{{{labels}}} {}\nplurx_cluster_serving_monitor_wake_lateness_seconds_last{{{labels}}} {}\n",wake.samples,wake.total.as_secs_f64(),wake.maximum.as_secs_f64(),wake.last.as_secs_f64()));
        out
    }

    #[cfg(not(feature = "cluster"))]
    pub fn timing_prometheus(&self, _uptime: std::time::Duration) -> String {
        String::new()
    }

    /// Process-wide atomics copied at scrape time, with no Store query.
    pub fn read_pool_wait(&self) -> Option<ReadPoolWait> {
        by_backend!(&self.cluster.backend,
            raft(_) => Some(hiqlite::db_read_pool_wait().into()),
            local(_) => None)
    }

    /// Fixed-label writer counters.
    pub fn writer_replies(&self) -> Vec<WriterReplyObservation> {
        by_backend!(&self.cluster.backend,
            raft(_) => hiqlite::db_writer_abandoned_replies()
                .into_iter().map(WriterReplyObservation::from).collect(),
            local(_) => Vec::new())
    }

    pub fn live_wal(&self) -> Option<WalStatusSnapshot> {
        by_backend!(&self.cluster.backend,
            raft(raft) => raft.replication.wal_status_snapshot().map(Into::into),
            local(_) => None)
    }

    pub fn local_transport(&self) -> Option<SnapshotTransportStatus> {
        by_backend!(&self.cluster.backend,
            raft(raft) => raft.replication.transport_status_snapshot().map(Into::into),
            local(_) => None)
    }

    pub async fn private_transport(
        &self,
        _raft_id: u64,
    ) -> Result<Option<SnapshotTransportStatus>, String> {
        by_backend!(&self.cluster.backend,
            raft(raft) => raft.replication.peer_transport_status(_raft_id).await.map(|sample| sample.map(Into::into)),
            local(_) => Err("peer transport status requires replicated storage".to_owned()))
    }

    pub fn raft(&self) -> PassiveRaftMetricsView {
        by_backend!(&self.cluster.backend,
            raft(raft) => raft.replication.metrics_handle().snapshot(),
            local(_) => PassiveRaftMetricsView::default())
    }
    pub fn members(&self) -> plurx_core::cluster::membership_types::PassiveMembershipMetricsView {
        by_backend!(&self.cluster.backend,
        raft(raft) => raft.membership.metrics_handle().snapshot(),
        local(_) => plurx_core::cluster::membership_types::PassiveMembershipMetricsView {
            replicated: false,
            valid: false,
            age_seconds: None,
            errors: 0,
            sample: None,
        })
    }
}

/// Owned notifications for applied standing; no Store access or relay task.
#[derive(Clone)]
pub struct StandingWatch {
    cluster: Cluster,
    #[cfg(feature = "cluster")]
    changes: Option<hiqlite::LocalDbRaftMetrics>,
    #[cfg(feature = "cluster")]
    last: Standing,
    #[cfg(feature = "cluster")]
    ended: bool,
}
impl StandingWatch {
    pub fn current(&self) -> Standing {
        self.cluster.role().standing
    }

    #[cfg(feature = "cluster")]
    pub async fn changed(&mut self) -> Option<Standing> {
        if self.ended {
            return std::future::pending().await;
        }
        loop {
            let current = self.current();
            if current != self.last {
                self.last = current;
                return Some(current);
            }
            if let Some(changes) = self.changes.as_mut() {
                if !changes.wait_for_change().await {
                    self.ended = true;
                    return None;
                }
                continue;
            }
            // No applied membership to watch: this standing never moves.
            return std::future::pending().await;
        }
    }

    #[cfg(not(feature = "cluster"))]
    pub async fn changed(&mut self) -> Option<Standing> {
        std::future::pending().await
    }
}

/// This node's place in the cluster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalRole {
    pub standing: Standing,
    pub admission: Admission,
}

impl LocalRole {
    /// Whether this process is part of a replicated cluster at all.
    pub fn is_clustered(self) -> bool {
        self.standing != Standing::Standalone
    }
}

/// Where the applied Raft membership puts this node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "cluster"), allow(dead_code))] // Shared by callers of either backend.
pub enum Standing {
    /// Unclustered: this process is the whole server.
    Standalone,
    Voter,
    Learner,
    /// Clustered, but the applied membership does not list this node.
    Absent,
}

/// Whether this node admits new work. `Maintenance` is the published drain
/// (`local_maintenance_active`); `Fenced` the published serving role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "cluster"), allow(dead_code))] // Shared by callers of either backend.
pub enum Admission {
    Open,
    Maintenance,
    Fenced,
}

/// What the caller wants peers for. Each purpose is its old producer's rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// The other committed voters, not removed or fenced, reachable or not
    /// (`activity_peers`).
    Voters,
    /// Ready media targets, learners included (`media_peers`).
    MediaWorkers,
    /// All committed members for remote control and Activity starts, stale or not.
    Operations,
    /// Reachable artwork recovery endpoints, without voter or readiness filtering.
    Artwork,
    /// The other voters a household client can go to: seen recently, and
    /// publishing a client origin, which is what each peer's `http_base` holds.
    ClientIngress,
}

/// A failed roster read. Displays exactly as the membership error it wraps,
/// so callers that report it keep their messages.
#[derive(Debug)]
pub struct ClusterError(MembershipError);

impl std::fmt::Display for ClusterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for ClusterError {}

impl ClusterError {
    /// A roster read that failed, for tests of how callers report one.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test() -> Self {
        Self(MembershipError::Unavailable)
    }
}

/// The peer directory (B2): one cached roster snapshot per process, kept
/// current by the applied mark and the applied Raft membership, never by a
/// timer. A hit costs atomic loads and the membership watch; a miss is one
/// local read. A standalone node's directory names no peer for any purpose.
#[derive(Clone)]
pub struct Directory {
    #[cfg(feature = "cluster")]
    inner: Option<RosterDirectory>,
}

#[cfg_attr(not(feature = "cluster"), allow(unused_variables))]
impl Directory {
    fn local() -> Self {
        Self {
            #[cfg(feature = "cluster")]
            inner: None,
        }
    }

    /// A directory with no applied mark: correct, never cached. For a
    /// subsystem a test wires to its own manager.
    #[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
    pub fn new(membership: MembershipManager) -> Self {
        Self::with_mark(membership, None)
    }

    #[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
    pub fn with_mark(
        membership: MembershipManager,
        mark: Option<hiqlite::AppliedMarkHandle>,
    ) -> Self {
        Self {
            inner: Some(membership.cluster_access().directory(mark)),
        }
    }

    /// The peers for `purpose`, evaluated now against the current snapshot.
    pub async fn peers(&self, purpose: Purpose) -> Result<Peers, ClusterError> {
        #[cfg(feature = "cluster")]
        if let Some(inner) = &self.inner {
            let snapshot = inner.snapshot().await.map_err(ClusterError)?;
            return Peers::of(&snapshot, purpose, roster_now().map_err(ClusterError)?);
        }
        Ok(Peers { list: Vec::new() })
    }

    /// Existing protocol consumers keep their original membership error type.
    pub async fn targets(&self, purpose: Purpose) -> Result<Vec<ActivityPeer>, MembershipError> {
        self.peers(purpose)
            .await
            .map(|peers| peers.list)
            .map_err(|error| error.0)
    }

    /// The caller's route policy decides whether ready learners are eligible.
    pub async fn media_targets_for_route(
        &self,
        allow_learners: bool,
    ) -> Result<Vec<ActivityPeer>, MembershipError> {
        #[cfg(feature = "cluster")]
        if let Some(inner) = &self.inner {
            return inner
                .snapshot()
                .await?
                .media_workers(roster_now()?, allow_learners);
        }
        Ok(Vec::new())
    }

    /// Whether another node is a learner in the applied Raft membership
    /// ([`RosterSnapshot::is_learner`]). A standalone node has none.
    pub async fn is_learner(&self, node_id: &str) -> Result<bool, ClusterError> {
        #[cfg(feature = "cluster")]
        if let Some(inner) = &self.inner {
            let snapshot = inner.snapshot().await.map_err(ClusterError)?;
            return Ok(snapshot.is_learner(node_id));
        }
        Ok(false)
    }

    /// Whether the applied Raft membership lists this node alone
    /// ([`RosterSnapshot::is_sole_member`]). A standalone node has none.
    pub async fn is_sole_member(&self) -> Result<bool, ClusterError> {
        #[cfg(feature = "cluster")]
        if let Some(inner) = &self.inner {
            let snapshot = inner.snapshot().await.map_err(ClusterError)?;
            return Ok(snapshot.is_sole_member());
        }
        Ok(false)
    }

    /// The other committed voters with the voter facts of the same snapshot.
    /// A standalone node counts itself as the one voter it would be, as an
    /// unreplicated roster snapshot did, and is no committed voter.
    pub async fn voters(&self) -> Result<Voters, ClusterError> {
        #[cfg(feature = "cluster")]
        if let Some(inner) = &self.inner {
            let snapshot = inner.snapshot().await.map_err(ClusterError)?;
            return Ok(Voters::of(&snapshot, roster_now().map_err(ClusterError)?));
        }
        Ok(Voters {
            peers: Peers { list: Vec::new() },
            voter_count: 1,
            local_is_voter: None,
        })
    }

    pub fn reads(&self) -> PeerDirectoryReadCounts {
        #[cfg(feature = "cluster")]
        if let Some(inner) = &self.inner {
            return inner.reads();
        }
        PeerDirectoryReadCounts::default()
    }
}

/// One purpose's peers.
pub struct Peers {
    list: Vec<ActivityPeer>,
}

impl Peers {
    /// `purpose`'s rule over `snapshot` at `now`.
    #[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
    pub fn from_snapshot_for_test(
        snapshot: &RosterSnapshot,
        purpose: Purpose,
        now: i64,
    ) -> Result<Self, ClusterError> {
        Self::of(snapshot, purpose, now)
    }

    #[cfg(feature = "cluster")]
    fn of(snapshot: &RosterSnapshot, purpose: Purpose, now: i64) -> Result<Self, ClusterError> {
        let list = match purpose {
            Purpose::Voters => snapshot.voters(now),
            Purpose::MediaWorkers => snapshot.media_workers(now, true).map_err(ClusterError)?,
            Purpose::Operations => snapshot.operations(now).map_err(ClusterError)?,
            Purpose::Artwork => snapshot.artwork(now),
            Purpose::ClientIngress => snapshot.client_ingress(now),
        };
        Ok(Self { list })
    }

    /// Peers over a fixed list.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test(list: Vec<ActivityPeer>) -> Self {
        Self { list }
    }

    /// Every peer the purpose admits, reachable or not, in roster order.
    pub fn all(&self) -> &[ActivityPeer] {
        &self.list
    }

    /// Peers that are reachable and have an HTTP base to reach them at.
    pub fn reachable(&self) -> impl Iterator<Item = &ActivityPeer> {
        self.list
            .iter()
            .filter(|peer| peer.reachable && peer.http_base.is_some())
    }

    /// One reachable peer with an HTTP base, by node id: `(node_id, base)`.
    pub fn find(&self, node_id: &str) -> Option<(String, String)> {
        self.reachable()
            .find(|peer| peer.node_id == node_id)
            .and_then(|peer| {
                peer.http_base
                    .clone()
                    .map(|base| (peer.node_id.clone(), base))
            })
    }
}

/// The other committed voters ([`Purpose::Voters`]) and the voter facts of
/// the snapshot they came from. Only a voter list can say whether every
/// voter is visible, so only this type has [`Voters::complete`].
pub struct Voters {
    peers: Peers,
    voter_count: usize,
    /// `None` for an unclustered process, which has no membership.
    local_is_voter: Option<bool>,
}

impl Voters {
    #[cfg(feature = "cluster")]
    fn of(snapshot: &RosterSnapshot, now: i64) -> Self {
        Self {
            peers: Peers {
                list: snapshot.voters(now),
            },
            voter_count: snapshot.voter_count(),
            local_is_voter: snapshot.local_is_voter().ok(),
        }
    }

    /// Voters over a fixed list and voter facts.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test(
        list: Vec<ActivityPeer>,
        voter_count: usize,
        local_is_voter: Option<bool>,
    ) -> Self {
        Self {
            peers: Peers { list },
            voter_count,
            local_is_voter,
        }
    }

    /// The other voters.
    pub fn peers(&self) -> &Peers {
        &self.peers
    }

    /// Whether this process is clustered at all.
    pub fn is_clustered(&self) -> bool {
        self.local_is_voter.is_some()
    }

    /// Whether this node is a committed voter, on the same snapshot; an
    /// unclustered process has no membership to be one of.
    pub fn local_is_voter(&self) -> Result<bool, ClusterError> {
        self.local_is_voter
            .ok_or(ClusterError(MembershipError::Unavailable))
    }

    /// Whether every committed voter is visible: the other voters plus this
    /// node when it is one (audit F1). The three facts come from one
    /// snapshot, so a membership change cannot fall between them.
    pub fn complete(&self) -> Result<bool, ClusterError> {
        Ok(self
            .peers
            .list
            .len()
            .saturating_add(usize::from(self.local_is_voter()?))
            == self.voter_count)
    }

    /// Committed voters including this node (`activity_voter_count`).
    pub fn voter_count(&self) -> usize {
        self.voter_count
    }
}

#[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
pub mod roster_fixture {
    use plurx_core::cluster::membership::directory::TestRosterRow;
    pub const NOW: i64 = 1_800_000_000_000;
    /// A clustered roster row: `(raft id, role, reachable, has base, ready)`.
    pub fn row(
        raft_id: u64,
        role: &str,
        reachable: bool,
        base: bool,
        ready: bool,
    ) -> TestRosterRow {
        let seen = if reachable { NOW - 1_000 } else { NOW - 60_000 };
        TestRosterRow {
            node_id: format!("node-{raft_id}"),
            raft_id,
            last_seen_at: seen,
            role: Some(role.to_owned()),
            http_base: base.then(|| format!("http://node-{raft_id}.invalid")),
            client_origin: base.then(|| format!("https://node-{raft_id}.invalid:32443")),
            bounded_read_ready: ready,
            observed_at: Some(NOW - 1_000),
        }
    }
}

#[cfg(all(test, feature = "cluster"))]
mod tests {
    use super::roster_fixture::{row, NOW};
    use super::*;

    fn peer(node: &str, reachable: bool, base: bool) -> ActivityPeer {
        ActivityPeer {
            node_id: node.to_owned(),
            raft_id: 2,
            http_base: base.then(|| format!("http://{node}.invalid")),
            reachable,
        }
    }

    /// Local node 1. Voters 1, 2, 3, 4; learner 5; 6 a row that Raft does
    /// not list.
    fn roster(local: u64) -> RosterSnapshot {
        RosterSnapshot::for_tests(
            local,
            &[1, 2, 3, 4, 5],
            &[1, 2, 3, 4],
            [
                row(1, "voter", true, true, true),
                row(2, "voter", true, true, true),
                row(3, "voter", false, true, true),
                row(4, "voter", true, false, false),
                row(5, "learner", true, true, true),
                row(6, "voter", true, true, true),
            ]
            .into_iter()
            .filter(|row| row.raft_id != local)
            .collect(),
        )
    }

    fn ids(peers: &Peers) -> Vec<String> {
        peers
            .all()
            .iter()
            .map(|peer| peer.node_id.clone())
            .collect()
    }

    /// Each purpose maps to its own rule on a clustered snapshot, not to
    /// another purpose's.
    #[test]
    fn each_purpose_maps_to_its_rule_on_a_clustered_snapshot() {
        let snapshot = roster(1);
        assert_eq!(
            ids(&Peers::of(&snapshot, Purpose::Voters, NOW).expect("voters")),
            ["node-2", "node-3", "node-4"],
            "voters: every other committed voter, reachable or not"
        );
        assert_eq!(
            ids(&Peers::of(&snapshot, Purpose::MediaWorkers, NOW).expect("roles")),
            ["node-2", "node-3", "node-5"],
            "media workers: ready members, learners included"
        );
        assert_eq!(
            ids(&Peers::of(&snapshot, Purpose::Operations, NOW).expect("operations")),
            ["node-2", "node-3", "node-4", "node-5"],
            "operations: every committed member, including stale voters and learners"
        );
        assert_eq!(
            ids(&Peers::of(&snapshot, Purpose::Artwork, NOW).expect("artwork")),
            ["node-2", "node-5", "node-6"],
            "artwork includes a noncommitted endpoint, without stale or missing endpoints"
        );
        let ingress = Peers::of(&snapshot, Purpose::ClientIngress, NOW).expect("ingress");
        assert_eq!(
            ids(&ingress),
            ["node-2"],
            "client ingress: committed voters only, without stale or unpublished ones"
        );
        assert_eq!(
            ingress.all()[0].http_base.as_deref(),
            Some("https://node-2.invalid:32443"),
            "a client is given the client origin, not the peer endpoint"
        );
    }

    #[test]
    fn ingress_nodes_put_this_node_first_and_never_show_a_node_id() {
        let origin = |id: u64| format!("https://media{id}.lan:32443");
        let voter = |id: u64| ActivityPeer {
            node_id: format!("node-{id}"),
            raft_id: id,
            http_base: Some(origin(id)),
            reachable: true,
        };
        let names = std::collections::BTreeMap::from([("node-1".to_owned(), "lab1".to_owned())]);
        let listed = |own, peers| {
            operations::ingress_nodes(own, peers, &names)
                .into_iter()
                .map(|node| (node.url, node.label))
                .collect::<Vec<_>>()
        };
        let own = Some((origin(3), Some("lab3".to_owned())));
        assert_eq!(
            listed(own.clone(), Ok(vec![voter(1), voter(2), voter(3)])),
            [
                (origin(3), "lab3".to_owned()),
                (origin(1), "lab1".to_owned()),
                (origin(2), "media2.lan".to_owned()),
            ],
            "self first, a missing name falls back to the host, a repeated origin is listed once"
        );
        assert_eq!(
            listed(None, Ok(vec![voter(1)])),
            [(origin(1), "lab1".to_owned())]
        );
        assert_eq!(
            listed(Some((origin(3), None)), Ok(Vec::new())),
            [(origin(3), "media3.lan".to_owned())]
        );
        assert_eq!(
            listed(own, Err(MembershipError::Unavailable)),
            [(origin(3), "lab3".to_owned())],
            "an unreadable roster never hides the answering voter"
        );
        assert!(listed(None, Err(MembershipError::Unavailable)).is_empty());
    }

    /// A learner is a Raft member that is not a voter; the stored role of a
    /// row Raft does not list does not make it one.
    #[test]
    fn a_learner_is_a_member_raft_lists_without_a_vote() {
        let snapshot = roster(1);
        assert!(snapshot.is_learner("node-5"));
        assert!(!snapshot.is_learner("node-2"), "voter");
        assert!(!snapshot.is_learner("node-4"), "a stale voter is a voter");
        assert!(!snapshot.is_learner("node-6"), "not in the membership");
        assert!(!snapshot.is_learner("node-1"), "no row for this node");
        assert!(!snapshot.is_learner("unknown"));
        assert!(!RosterSnapshot::standalone().is_learner("node-5"));
    }

    /// Only the applied membership says that the others left: not a missing
    /// row, a member without a vote, or a removed node's own list.
    #[test]
    fn a_node_is_alone_only_when_raft_lists_it_and_no_other() {
        let alone = |local, members: &[u64], voters: &[u64]| {
            RosterSnapshot::for_tests(local, members, voters, Vec::new()).is_sole_member()
        };
        assert!(alone(1, &[1], &[1]));
        assert!(!alone(1, &[1, 2], &[1, 2]), "a voter without a row");
        assert!(!alone(1, &[1, 2], &[1]), "a learner");
        assert!(!alone(1, &[2], &[2]), "removed");
        assert!(!alone(1, &[1], &[]), "no vote");
        assert!(!alone(1, &[], &[]), "nothing applied yet");
        assert!(!RosterSnapshot::standalone().is_sole_member());
    }

    /// `Voters` carries the voter facts of the same snapshot.
    #[test]
    fn voters_take_their_facts_from_the_snapshot() {
        let voter = Voters::of(&roster(1), NOW);
        assert_eq!(voter.voter_count(), 4);
        assert!(voter.local_is_voter().expect("clustered"));
        assert!(voter.is_clustered());
        assert!(
            voter.complete().expect("clustered"),
            "3 others + this voter"
        );
        let learner = Voters::of(&roster(5), NOW);
        assert!(!learner.local_is_voter().expect("clustered"));
        assert!(learner.complete().expect("clustered"), "4 others, no self");
        let standalone = Voters::of(&RosterSnapshot::standalone(), NOW);
        assert!(!standalone.is_clustered());
        assert!(standalone.complete().is_err());
    }

    /// F1: "every voter is visible" counts this node only when it is a
    /// voter. Counting it unconditionally made the clause `n != n + 1` on a
    /// learner, in two files; it now exists once.
    #[test]
    fn complete_counts_this_node_only_when_it_votes() {
        let one = vec![peer("peer-a", true, true)];
        let complete = |count, local| {
            Voters::for_test(one.clone(), count, local)
                .complete()
                .expect("clustered")
        };
        assert!(complete(2, Some(true)));
        assert!(!complete(3, Some(true)));
        assert!(complete(1, Some(false)));
        assert!(!complete(2, Some(false)));
        assert!(Voters::for_test(one, 1, None).complete().is_err());
    }

    #[test]
    fn find_names_only_a_reachable_peer_with_a_base() {
        let peers = Peers::for_test(vec![
            peer("up", true, true),
            peer("down", false, true),
            peer("baseless", true, false),
        ]);
        assert_eq!(
            peers.find("up"),
            Some(("up".to_owned(), "http://up.invalid".to_owned()))
        );
        assert_eq!(peers.find("down"), None);
        assert_eq!(peers.find("baseless"), None);
        assert_eq!(peers.find("missing"), None);
        assert_eq!(peers.reachable().count(), 1);
    }

    #[tokio::test]
    async fn an_unclustered_process_is_standalone_open_and_peerless() {
        let cluster = Cluster::new(
            ServingFence::new(
                plurx_core::cluster::migration::status::ReplicationMonitor::sqlite()
                    .metrics_handle(),
            ),
            MembershipManager::unavailable(),
            plurx_core::cluster::migration::status::ReplicationMonitor::sqlite(),
            None,
        );
        assert_eq!(
            cluster.role(),
            LocalRole {
                standing: Standing::Standalone,
                admission: Admission::Open
            }
        );
        assert!(!cluster.role().is_clustered());
        let voters = cluster.directory().voters().await.expect("standalone");
        assert!(voters.peers().all().is_empty());
        assert_eq!(voters.voter_count(), 1);
        assert!(voters.local_is_voter().is_err());
        assert!(cluster
            .peers(Purpose::MediaWorkers)
            .await
            .expect("standalone")
            .all()
            .is_empty());
        assert_eq!(cluster.directory().reads().hit, 2);
    }
}

// BEGIN PEER CALL IMPLEMENTATION
pub mod calls {
    //! Shared, bounded HTTP transport for voter-to-voter control requests.
    //!
    //! Peer origins come only from committed membership. Redirects are disabled,
    //! every response is read under the caller's common deadline and byte budget,
    //! and exact requests bind their raw body and route into the node signature.

    use std::future::Future;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use std::sync::Arc;

    use plurx_core::cluster::clock::ClusterClockGuard;
    #[cfg(feature = "cluster")]
    use plurx_core::cluster::membership::MembershipManager;
    use plurx_core::cluster::membership_types::{
        normalize_internal_http_base, InternalPeerAuth, MembershipError,
    };

    pub const INTERNAL_CLOCK_PATH: &str = "/_internal/v1/clock";
    pub const REMOTE_START_HDR10PLUS_HEADER: &str = "x-plurx-start-hdr10plus";
    pub const ENHANCEMENT_STATUS_HEADER: &str = "x-plurx-enhancement-status";
    pub const NODE_HEADER: &str = "x-plurx-cluster-node";
    pub const TARGET_HEADER: &str = "x-plurx-cluster-target";
    pub const TIMESTAMP_HEADER: &str = "x-plurx-cluster-time-ms";
    pub const NONCE_HEADER: &str = "x-plurx-cluster-nonce";
    pub const SIGNATURE_HEADER: &str = "x-plurx-cluster-signature";
    pub const RESPONSE_SIGNATURE_HEADER: &str = "x-plurx-response-signature";

    /// Race bounded, lookup-owned holder futures. Dropping the stream cancels
    /// pending requests; callers validate each answer before selecting a winner.
    /// The same absolute deadline bounds all candidate work, including
    /// best-effort cleanup. Callers pass it to each wire request as well.
    pub fn race_holders<F: Future>(
        requests: impl IntoIterator<Item = F>,
        deadline: tokio::time::Instant,
    ) -> impl futures_util::Stream<Item = F::Output> {
        use futures_util::StreamExt;
        futures_util::stream::iter(requests)
            .buffer_unordered(4)
            .take_until(tokio::time::sleep_until(deadline))
            // A candidate can cross the deadline during a synchronous poll
            // (for example digest validation). The timer was checked before
            // that poll; refuse a late Ready item at the yield boundary too.
            .take_while(move |_| {
                futures_util::future::ready(tokio::time::Instant::now() < deadline)
            })
    }

    #[derive(Clone, Copy)]
    #[allow(clippy::enum_variant_names)] // names distinguish the exact request and response authentication scopes
    pub enum PeerAuthMode {
        ExactRequest,
        /// A voter control response must prove its status and exact body too.
        ExactRequestAndResponse,
        /// A committed member, including a learner, must prove the response.
        ExactRequestAndMemberResponse,
        /// Preserve legacy response facts, with optional authenticated additions.
        ExactRequestWithOptionalMemberResponse,
    }

    #[derive(Debug)]
    pub struct PeerResponse {
        pub dv_processing_header: Option<String>,
        pub hdr10plus_header: Option<String>,
        pub processing_skip_header: Option<String>,
        pub enhancement_status_header: Option<String>,
        pub status: reqwest::StatusCode,
        pub body: Vec<u8>,
        pub clock_timing: Option<(i64, i64, plurx_core::cluster::clock::ClockDecisionTicket)>,
    }

    pub const AUTH_REFUSAL_HEADER: &str = "x-plurx-peer-auth-refusal";

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PeerAuthRefusal {
        InvalidProof,
        RateLimited,
        ReplayCapacity,
        AuthorityUnavailable,
        Unclassified,
    }

    impl PeerAuthRefusal {
        fn wire(self) -> Option<&'static str> {
            match self {
                Self::InvalidProof => Some("invalid_proof"),
                Self::RateLimited => Some("rate_limited"),
                Self::ReplayCapacity => Some("replay_capacity"),
                Self::AuthorityUnavailable => Some("authority_unavailable"),
                Self::Unclassified => None,
            }
        }
    }

    tokio::task_local! {
        static AUTH_REFUSAL: std::cell::Cell<Option<PeerAuthRefusal>>;
    }

    pub(super) fn observe_authorization(
        result: Result<bool, MembershipError>,
    ) -> Result<bool, MembershipError> {
        use plurx_core::cluster::membership_types::PeerAuthAdmissionRefusal;
        let refusal = match &result {
            Ok(true) => None,
            Ok(false) => Some(PeerAuthRefusal::InvalidProof),
            Err(MembershipError::PeerAuthenticationAdmission(
                PeerAuthAdmissionRefusal::RateLimited,
            )) => Some(PeerAuthRefusal::RateLimited),
            Err(MembershipError::PeerAuthenticationAdmission(
                PeerAuthAdmissionRefusal::ReplayCapacity,
            )) => Some(PeerAuthRefusal::ReplayCapacity),
            Err(_) => Some(PeerAuthRefusal::AuthorityUnavailable),
        };
        // Success clears an earlier attempted mechanism. Outside an HTTP
        // scope this remains diagnostic metadata and changes nothing.
        let _ = AUTH_REFUSAL.try_with(|slot| slot.set(refusal));
        // These cases used to be Ok(false). Keep each route's existing
        // status/body behavior while carrying their real diagnostic class in
        // the response-only context. No refusal becomes an authorization.
        match result {
            Err(MembershipError::PeerAuthenticationAdmission(_)) => Ok(false),
            result => result,
        }
    }

    pub async fn auth_refusal_response(
        request: axum::extract::Request,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        let (mut response, refusal) = AUTH_REFUSAL
            .scope(std::cell::Cell::new(None), async move {
                let response = next.run(request).await;
                let refusal = AUTH_REFUSAL.with(std::cell::Cell::get);
                (response, refusal)
            })
            .await;
        // Never reflect an incoming/proxied or inner-handler hint. Only this
        // request's actual observed peer refusal can publish the private header.
        response.headers_mut().remove(AUTH_REFUSAL_HEADER);
        if response.status() == axum::http::StatusCode::UNAUTHORIZED {
            if let Some(value) = refusal.and_then(PeerAuthRefusal::wire) {
                response.headers_mut().insert(
                    AUTH_REFUSAL_HEADER,
                    axum::http::HeaderValue::from_static(value),
                );
            }
        }
        response
    }

    fn authentication_refusal(
        status: reqwest::StatusCode,
        headers: &reqwest::header::HeaderMap,
    ) -> Option<PeerAuthRefusal> {
        if status != reqwest::StatusCode::UNAUTHORIZED {
            return None;
        }
        let mut values = headers.get_all(AUTH_REFUSAL_HEADER).iter();
        let value = values.next();
        let parsed = if values.next().is_none() {
            value
                .filter(|value| value.as_bytes().len() <= 32)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| match value {
                    "invalid_proof" => Some(PeerAuthRefusal::InvalidProof),
                    "rate_limited" => Some(PeerAuthRefusal::RateLimited),
                    "replay_capacity" => Some(PeerAuthRefusal::ReplayCapacity),
                    "authority_unavailable" => Some(PeerAuthRefusal::AuthorityUnavailable),
                    _ => None,
                })
        } else {
            None
        };
        Some(parsed.unwrap_or(PeerAuthRefusal::Unclassified))
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PeerTransportError {
        /// This node could not construct/sign the request; no peer failure
        /// has been observed and no negative health receipt may be published.
        LocalUnavailable,
        /// Advisory refusal metadata is never an authenticated response or ack.
        AuthenticationRefused(PeerAuthRefusal),
        /// A response-bound call was answered with this non-success status and
        /// no response signature: a layer in front of the signing handler
        /// (the capacity gate's 503, a body limit) or a hop on the path. Like
        /// a refusal it authenticates nothing and is never an ack, but the
        /// peer was reached and answered, which `InvalidResponse` would hide.
        UnauthenticatedStatus(u16),
        Unreachable,
        TimedOut,
        InvalidResponse,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum PeerCallOutcome {
        Responded(u16),
        Refused(PeerAuthRefusal),
        Unreachable,
        TimedOut,
        InvalidResponse,
    }

    impl PeerCallOutcome {
        fn failure(error: PeerTransportError) -> Option<Self> {
            match error {
                PeerTransportError::LocalUnavailable => None,
                PeerTransportError::AuthenticationRefused(refusal) => Some(Self::Refused(refusal)),
                // A bound call answered unsigned never reached the signer, so
                // it must not rank this origin as a healthy answering peer.
                PeerTransportError::UnauthenticatedStatus(_) => Some(Self::InvalidResponse),
                PeerTransportError::Unreachable => Some(Self::Unreachable),
                PeerTransportError::TimedOut => Some(Self::TimedOut),
                PeerTransportError::InvalidResponse => Some(Self::InvalidResponse),
            }
        }
    }

    struct PeerCallObservation {
        origin: String,
        observed_at: tokio::time::Instant,
        outcome: PeerCallOutcome,
    }

    /// Passive receipts, bounded by the maximum committed roster. A receipt
    /// ranks attempts only; it never grants authority or removes a candidate.
    #[derive(Default)]
    struct PeerOutcomes(std::sync::Mutex<std::collections::BTreeMap<String, PeerCallObservation>>);

    impl PeerOutcomes {
        fn observe(&self, node_id: &str, origin: &str, outcome: PeerCallOutcome) {
            if node_id.len() > 256 || origin.len() > 8192 {
                return;
            }
            let Ok(mut peers) = self.0.lock() else { return };
            if !peers.contains_key(node_id) && peers.len() >= 64 {
                let oldest = peers
                    .iter()
                    .min_by_key(|(_, receipt)| receipt.observed_at)
                    .map(|(node, _)| node.clone());
                if let Some(oldest) = oldest {
                    peers.remove(&oldest);
                }
            }
            peers.insert(
                node_id.to_owned(),
                PeerCallObservation {
                    origin: origin.to_owned(),
                    observed_at: tokio::time::Instant::now(),
                    outcome,
                },
            );
        }

        fn preference(&self, node_id: &str, origin: &str, max_age: Duration) -> u8 {
            let Ok(peers) = self.0.lock() else { return 1 };
            let Some(receipt) = peers.get(node_id) else {
                return 1;
            };
            if receipt.origin != origin || receipt.observed_at.elapsed() >= max_age {
                return 1;
            }
            match receipt.outcome {
                PeerCallOutcome::Responded(status)
                    if status < 500 && !matches!(status, 401 | 403 | 429) =>
                {
                    0
                }
                PeerCallOutcome::Refused(
                    PeerAuthRefusal::RateLimited
                    | PeerAuthRefusal::ReplayCapacity
                    | PeerAuthRefusal::AuthorityUnavailable,
                ) => 1,
                PeerCallOutcome::Refused(
                    PeerAuthRefusal::InvalidProof | PeerAuthRefusal::Unclassified,
                )
                | PeerCallOutcome::Responded(_)
                | PeerCallOutcome::Unreachable
                | PeerCallOutcome::TimedOut
                | PeerCallOutcome::InvalidResponse => 2,
            }
        }
    }

    /// A peer read whose sender is proven and whose membership is not yet: it
    /// may wait, and must be confirmed before it is answered.
    #[must_use = "an admitted read is not authorized until its peer is confirmed"]
    pub struct AdmittedPeerRead {
        node_id: String,
    }

    /// Exact inbound authorization and response signing share the existing
    /// core algorithm, without requiring an outbound HTTP pool.
    #[derive(Clone)]
    pub struct PeerAuthentication {
        signer: Signer,
    }
    impl PeerAuthentication {
        #[cfg(feature = "cluster")]
        pub(super) fn new(membership: MembershipManager) -> Self {
            Self {
                signer: Signer::Raft(membership),
            }
        }
        /// A standalone node's authentication: no peer proof is ever valid.
        pub(super) fn local(clock: Arc<ClusterClockGuard>) -> Self {
            Self {
                signer: Signer::Local(clock),
            }
        }
        pub async fn authorize_read_request(
            &self,
            auth: &InternalPeerAuth,
            method: &str,
            path: &str,
            body: &[u8],
        ) -> Result<bool, MembershipError> {
            observe_authorization(
                self.signer
                    .authorize_internal_peer_read_request(auth, method, path, body)
                    .await,
            )
        }
        /// Admit a read this node may have to hold through its own loss of
        /// quorum: who sent it, without the membership proof that needs the
        /// quorum. [`Self::confirm_read_peer`] completes the authorization.
        pub async fn admit_read_request(
            &self,
            auth: &InternalPeerAuth,
            method: &str,
            path: &str,
            body: &[u8],
        ) -> Result<Option<AdmittedPeerRead>, MembershipError> {
            let admitted = observe_authorization(
                self.signer
                    .admit_internal_peer_read_request(auth, method, path, body)
                    .await,
            )?;
            Ok(admitted.then(|| AdmittedPeerRead {
                node_id: auth.node_id.clone(),
            }))
        }
        /// Whether the sender of an admitted read is a live member now.
        pub async fn confirm_read_peer(
            &self,
            read: AdmittedPeerRead,
        ) -> Result<bool, MembershipError> {
            observe_authorization(
                self.signer
                    .confirm_internal_peer_reader(&read.node_id)
                    .await,
            )
        }
        pub async fn authorize_voter_request(
            &self,
            auth: &InternalPeerAuth,
            method: &str,
            path: &str,
            body: &[u8],
        ) -> Result<bool, MembershipError> {
            observe_authorization(
                self.signer
                    .authorize_internal_peer_voter_request(auth, method, path, body)
                    .await,
            )
        }
        pub async fn authorize_exact_request(
            &self,
            auth: &InternalPeerAuth,
            method: &str,
            path: &str,
            body: &[u8],
        ) -> Result<bool, MembershipError> {
            observe_authorization(
                self.signer
                    .authorize_internal_peer_request(auth, method, path, body)
                    .await,
            )
        }
        pub fn sign_exact_response(
            &self,
            target_node_id: &str,
            nonce: &str,
            path: &str,
            response: &[u8],
        ) -> Result<String, MembershipError> {
            self.signer
                .sign_internal_peer_response(target_node_id, nonce, path, response)
        }
    }

    /// Who signs this node's peer requests and proves peers' answers: the
    /// cluster's membership manager, or nobody on a standalone node, which
    /// has no peer. Every Local answer is the refusal an unreplicated
    /// membership manager gave.
    #[derive(Clone)]
    enum Signer {
        Local(Arc<ClusterClockGuard>),
        #[cfg(feature = "cluster")]
        Raft(MembershipManager),
    }

    #[cfg_attr(not(feature = "cluster"), allow(unused_variables))]
    impl Signer {
        fn clock_guard(&self) -> Arc<ClusterClockGuard> {
            match self {
                Self::Local(clock) => Arc::clone(clock),
                #[cfg(feature = "cluster")]
                Self::Raft(membership) => membership.clock_guard(),
            }
        }

        fn sign_internal_peer_request(
            &self,
            target_node_id: &str,
            timestamp_ms: i64,
            nonce: &str,
            method: &str,
            path: &str,
            body: &[u8],
        ) -> Result<InternalPeerAuth, MembershipError> {
            match self {
                Self::Local(_) => Err(MembershipError::Unavailable),
                #[cfg(feature = "cluster")]
                Self::Raft(membership) => membership.sign_internal_peer_request(
                    target_node_id,
                    timestamp_ms,
                    nonce,
                    method,
                    path,
                    body,
                ),
            }
        }

        fn sign_internal_peer_response(
            &self,
            target_node_id: &str,
            request_nonce: &str,
            path: &str,
            response: &[u8],
        ) -> Result<String, MembershipError> {
            match self {
                Self::Local(_) => Err(MembershipError::Unavailable),
                #[cfg(feature = "cluster")]
                Self::Raft(membership) => membership.sign_internal_peer_response(
                    target_node_id,
                    request_nonce,
                    path,
                    response,
                ),
            }
        }

        async fn authorize_internal_peer_member_response(
            &self,
            source_node_id: &str,
            target_node: &str,
            request_nonce: &str,
            path: &str,
            response: &[u8],
            signature: &str,
        ) -> Result<bool, MembershipError> {
            match self {
                Self::Local(_) => Err(MembershipError::Unavailable),
                #[cfg(feature = "cluster")]
                Self::Raft(membership) => {
                    membership
                        .authorize_internal_peer_member_response(
                            source_node_id,
                            target_node,
                            request_nonce,
                            path,
                            response,
                            signature,
                        )
                        .await
                }
            }
        }

        async fn authorize_internal_peer_response(
            &self,
            source_node_id: &str,
            target_node_id: &str,
            request_nonce: &str,
            path: &str,
            response: &[u8],
            signature: &str,
        ) -> Result<bool, MembershipError> {
            match self {
                Self::Local(_) => Err(MembershipError::Unavailable),
                #[cfg(feature = "cluster")]
                Self::Raft(membership) => {
                    membership
                        .authorize_internal_peer_response(
                            source_node_id,
                            target_node_id,
                            request_nonce,
                            path,
                            response,
                            signature,
                        )
                        .await
                }
            }
        }

        async fn authorize_internal_peer_read_request(
            &self,
            auth: &InternalPeerAuth,
            method: &str,
            path: &str,
            body: &[u8],
        ) -> Result<bool, MembershipError> {
            match self {
                Self::Local(_) => Err(MembershipError::Unavailable),
                #[cfg(feature = "cluster")]
                Self::Raft(membership) => {
                    membership
                        .authorize_internal_peer_read_request(auth, method, path, body)
                        .await
                }
            }
        }

        async fn admit_internal_peer_read_request(
            &self,
            auth: &InternalPeerAuth,
            method: &str,
            path: &str,
            body: &[u8],
        ) -> Result<bool, MembershipError> {
            match self {
                Self::Local(_) => Err(MembershipError::Unavailable),
                #[cfg(feature = "cluster")]
                Self::Raft(membership) => {
                    membership
                        .admit_internal_peer_read_request(auth, method, path, body)
                        .await
                }
            }
        }

        async fn confirm_internal_peer_reader(
            &self,
            node_id: &str,
        ) -> Result<bool, MembershipError> {
            match self {
                Self::Local(_) => Err(MembershipError::Unavailable),
                #[cfg(feature = "cluster")]
                Self::Raft(membership) => membership.confirm_internal_peer_reader(node_id).await,
            }
        }

        async fn authorize_internal_peer_voter_request(
            &self,
            auth: &InternalPeerAuth,
            method: &str,
            path: &str,
            body: &[u8],
        ) -> Result<bool, MembershipError> {
            match self {
                Self::Local(_) => Err(MembershipError::Unavailable),
                #[cfg(feature = "cluster")]
                Self::Raft(membership) => {
                    membership
                        .authorize_internal_peer_voter_request(auth, method, path, body)
                        .await
                }
            }
        }

        async fn authorize_internal_peer_request(
            &self,
            auth: &InternalPeerAuth,
            method: &str,
            path: &str,
            body: &[u8],
        ) -> Result<bool, MembershipError> {
            match self {
                Self::Local(_) => Err(MembershipError::Unavailable),
                #[cfg(feature = "cluster")]
                Self::Raft(membership) => {
                    membership
                        .authorize_internal_peer_request(auth, method, path, body)
                        .await
                }
            }
        }
    }

    #[derive(Clone)]
    pub struct PeerTransport {
        signer: Signer,
        client: Result<reqwest::Client, String>,
        /// Where [`Self::for_custody`] takes an assignment's own connections.
        #[cfg(feature = "cluster")]
        pools: Option<plurx_core::cluster::membership::PeerHttpClient>,
        outcomes: std::sync::Arc<PeerOutcomes>,
    }

    impl PeerTransport {
        /// A transport over the membership manager's pooled client. Building one
        /// is cheap and opens nothing: every transport made from the same cluster
        /// membership shares one connection pool, however many callers make one.
        #[cfg(feature = "cluster")]
        pub(super) fn new(membership: MembershipManager) -> Self {
            let pools = membership.peer_http();
            Self {
                signer: Signer::Raft(membership),
                client: pools.shared(),
                pools: Some(pools),
                outcomes: std::sync::Arc::new(PeerOutcomes::default()),
            }
        }

        /// This transport over the connections of one playback assignment, for
        /// requests that make the peer register the connection they arrive on.
        /// The peer closes those connections when the assignment retires, so
        /// no other request may share them. Requests that register nothing,
        /// End included, use the shared pool.
        #[must_use]
        pub fn for_custody(&self, incarnation: uuid::Uuid) -> Self {
            #[cfg(feature = "cluster")]
            if let Some(pools) = &self.pools {
                return Self {
                    client: pools.custody_lane(incarnation),
                    ..self.clone()
                };
            }
            // A standalone node has no peer and so no connection to separate.
            let _ = incarnation;
            self.clone()
        }

        /// A standalone node's transport: it has no peer, so it has no
        /// client, and every request is refused locally before anything is
        /// signed or sent.
        pub(super) fn local(clock: Arc<ClusterClockGuard>) -> Self {
            Self {
                signer: Signer::Local(clock),
                client: Err("a standalone node has no peer to call".to_owned()),
                #[cfg(feature = "cluster")]
                pools: None,
                outcomes: std::sync::Arc::new(PeerOutcomes::default()),
            }
        }

        /// Prefer recent responding peers without excluding any directory
        /// candidate. The caller supplies its existing lookup budget as age.
        pub fn preference(&self, node_id: &str, origin: &str, max_age: Duration) -> u8 {
            self.outcomes.preference(node_id, origin, max_age)
        }

        #[allow(clippy::too_many_arguments)]
        pub async fn request(
            &self,
            expected_node_id: &str,
            base: &str,
            method: reqwest::Method,
            path: &str,
            body: Vec<u8>,
            deadline: tokio::time::Instant,
            max_response_bytes: usize,
            auth_mode: PeerAuthMode,
        ) -> Result<PeerResponse, PeerTransportError> {
            self.request_with_optional_header(
                expected_node_id,
                base,
                method,
                path,
                body,
                deadline,
                max_response_bytes,
                auth_mode,
                None,
                None,
            )
            .await
            .map(|(response, _, _)| response)
        }

        /// Request the same route across mixed versions. The caller must ignore
        /// all supplemental evidence unless the exact member response verified.
        #[allow(clippy::too_many_arguments)]
        pub async fn request_with_optional_member_response(
            &self,
            expected_node_id: &str,
            base: &str,
            method: reqwest::Method,
            path: &str,
            body: Vec<u8>,
            deadline: tokio::time::Instant,
            max_response_bytes: usize,
        ) -> Result<(PeerResponse, bool), PeerTransportError> {
            self.request_with_optional_header(
                expected_node_id,
                base,
                method,
                path,
                body,
                deadline,
                max_response_bytes,
                PeerAuthMode::ExactRequestWithOptionalMemberResponse,
                None,
                None,
            )
            .await
            .map(|(response, _, verified)| (response, verified))
        }

        /// `request`, plus the peer's `Retry-After` when it is a small
        /// delay-seconds value, so a relay can hand the owner's hint to the
        /// client instead of inventing one.
        #[allow(clippy::too_many_arguments)]
        pub async fn request_with_retry_after(
            &self,
            expected_node_id: &str,
            base: &str,
            method: reqwest::Method,
            path: &str,
            body: Vec<u8>,
            deadline: tokio::time::Instant,
            max_response_bytes: usize,
            auth_mode: PeerAuthMode,
        ) -> Result<(PeerResponse, Option<u32>), PeerTransportError> {
            self.request_with_optional_header(
                expected_node_id,
                base,
                method,
                path,
                body,
                deadline,
                max_response_bytes,
                auth_mode,
                None,
                None,
            )
            .await
            .map(|(response, retry_after, _)| (response, retry_after))
        }

        #[allow(clippy::too_many_arguments)]
        pub async fn request_with_static_header(
            &self,
            expected_node_id: &str,
            base: &str,
            method: reqwest::Method,
            path: &str,
            body: Vec<u8>,
            deadline: tokio::time::Instant,
            max_response_bytes: usize,
            auth_mode: PeerAuthMode,
            header: (&'static str, &'static str),
        ) -> Result<PeerResponse, PeerTransportError> {
            self.request_with_optional_header(
                expected_node_id,
                base,
                method,
                path,
                body,
                deadline,
                max_response_bytes,
                auth_mode,
                Some(header),
                None,
            )
            .await
            .map(|(response, _, _)| response)
        }

        pub async fn clock_request(
            &self,
            expected_node_id: &str,
            base: &str,
        ) -> Result<PeerResponse, PeerTransportError> {
            let guard = self.signer.clock_guard();
            self.request_with_optional_header(
                expected_node_id,
                base,
                reqwest::Method::GET,
                INTERNAL_CLOCK_PATH,
                Vec::new(),
                deadline_after(Duration::from_secs(2)),
                1024,
                PeerAuthMode::ExactRequestAndMemberResponse,
                None,
                Some(&guard),
            )
            .await
            .map(|(response, _, _)| response)
        }

        #[allow(clippy::too_many_arguments)]
        async fn request_with_optional_header(
            &self,
            expected_node_id: &str,
            base: &str,
            method: reqwest::Method,
            path: &str,
            body: Vec<u8>,
            deadline: tokio::time::Instant,
            max_response_bytes: usize,
            auth_mode: PeerAuthMode,
            extra_header: Option<(&'static str, &'static str)>,
            clock_guard: Option<&plurx_core::cluster::clock::ClusterClockGuard>,
        ) -> Result<(PeerResponse, Option<u32>, bool), PeerTransportError> {
            let result = self
                .request_with_optional_header_inner(
                    expected_node_id,
                    base,
                    method,
                    path,
                    body,
                    deadline,
                    max_response_bytes,
                    auth_mode,
                    extra_header,
                    clock_guard,
                )
                .await;
            let outcome = match &result {
                Ok((response, _, _)) => Some(PeerCallOutcome::Responded(response.status.as_u16())),
                Err(error) => PeerCallOutcome::failure(*error),
            };
            // Cancelled requests have no terminal outcome and never mark a
            // healthy peer bad merely because another holder won the race.
            if let Some(outcome) = outcome {
                self.outcomes.observe(expected_node_id, base, outcome);
            }
            result
        }

        #[allow(clippy::too_many_arguments)]
        async fn request_with_optional_header_inner(
            &self,
            expected_node_id: &str,
            base: &str,
            method: reqwest::Method,
            path: &str,
            body: Vec<u8>,
            deadline: tokio::time::Instant,
            max_response_bytes: usize,
            auth_mode: PeerAuthMode,
            extra_header: Option<(&'static str, &'static str)>,
            clock_guard: Option<&plurx_core::cluster::clock::ClusterClockGuard>,
        ) -> Result<(PeerResponse, Option<u32>, bool), PeerTransportError> {
            let Some(url) = peer_url(base, path) else {
                return Err(PeerTransportError::LocalUnavailable);
            };
            let Some(client) = self.client.as_ref().ok() else {
                return Err(PeerTransportError::LocalUnavailable);
            };
            let clock_ticket = clock_guard.map(|guard| guard.ticket());
            let timestamp_ms = unix_ms();
            let method_name = method.as_str();
            let auth = match auth_mode {
                PeerAuthMode::ExactRequest
                | PeerAuthMode::ExactRequestAndResponse
                | PeerAuthMode::ExactRequestAndMemberResponse
                | PeerAuthMode::ExactRequestWithOptionalMemberResponse => {
                    self.signer.sign_internal_peer_request(
                        expected_node_id,
                        timestamp_ms,
                        &uuid::Uuid::new_v4().to_string(),
                        method_name,
                        path,
                        &body,
                    )
                }
            }
            .map_err(|_| PeerTransportError::LocalUnavailable)?;
            let response_binding = match auth_mode {
                PeerAuthMode::ExactRequestAndResponse => Some((
                    auth.node_id.clone(),
                    auth.nonce.clone(),
                    ResponseProof::Voter,
                )),
                PeerAuthMode::ExactRequestAndMemberResponse => Some((
                    auth.node_id.clone(),
                    auth.nonce.clone(),
                    ResponseProof::Member,
                )),
                PeerAuthMode::ExactRequestWithOptionalMemberResponse => Some((
                    auth.node_id.clone(),
                    auth.nonce.clone(),
                    ResponseProof::OptionalMember,
                )),
                PeerAuthMode::ExactRequest => None,
            };
            let mut request = signed_headers(client.request(method, url), &auth);
            if let Some((name, value)) = extra_header {
                request = request.header(name, value);
            }
            if !body.is_empty() {
                request = request
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(body);
            }
            let response = tokio::time::timeout_at(deadline, request.send())
                .await
                .map_err(|_| PeerTransportError::TimedOut)?
                .map_err(|error| {
                    if error.is_timeout() {
                        PeerTransportError::TimedOut
                    } else {
                        PeerTransportError::Unreachable
                    }
                })?;
            let signature = response.headers().get(RESPONSE_SIGNATURE_HEADER).cloned();
            let retry_after = retry_after_seconds(response.headers());
            let refusal = authentication_refusal(response.status(), response.headers());
            read_then_verify(
                response,
                deadline,
                max_response_bytes,
                timestamp_ms,
                clock_guard.zip(clock_ticket),
                |response| async move {
                    if let Some(refusal) = refusal {
                        return Err(PeerTransportError::AuthenticationRefused(refusal));
                    }
                    let response_verified = if let Some((target, nonce, proof)) = response_binding {
                        if proof == ResponseProof::OptionalMember && signature.is_none() {
                            return Ok((response, false));
                        }
                        #[cfg(any(test, feature = "test-support"))]
                        if signature.is_none() {
                            eprintln!("Peer diagnostic stage=missing_response_signature path={path} status={}", response.status);
                        }
                        let Some(signature) = signature.as_ref() else {
                            // An unsigned error status proves nothing about
                            // the call, so no caller may read its body, but it
                            // is still the status the peer path answered. An
                            // unsigned success is a protocol violation.
                            return Err(if response.status.is_success() {
                                PeerTransportError::InvalidResponse
                            } else {
                                PeerTransportError::UnauthenticatedStatus(
                                    response.status.as_u16(),
                                )
                            });
                        };
                        let signature = signature
                            .to_str()
                            .map_err(|_| PeerTransportError::InvalidResponse)?;
                        let payload = signed_response_payload(response.status.as_u16(), &response.body);
                        let verified = if proof != ResponseProof::Voter {
                            tokio::time::timeout_at(
                                deadline,
                                self.signer.authorize_internal_peer_member_response(
                                    expected_node_id,
                                    &target,
                                    &nonce,
                                    path,
                                    &payload,
                                    signature,
                                ),
                            )
                            .await
                            .map_err(|_| PeerTransportError::LocalUnavailable)?
                            .map_err(|_| PeerTransportError::LocalUnavailable)?
                        } else {
                            tokio::time::timeout_at(
                                deadline,
                                self.signer.authorize_internal_peer_response(
                                    expected_node_id,
                                    &target,
                                    &nonce,
                                    path,
                                    &payload,
                                    signature,
                                ),
                            )
                            .await
                            .map_err(|_| PeerTransportError::LocalUnavailable)?
                            .map_err(|_| PeerTransportError::LocalUnavailable)?
                        };
                        if !verified {
                            #[cfg(any(test, feature = "test-support"))]
                            eprintln!("Peer diagnostic stage=response_authentication path={path} status={}", response.status);
                            return Err(PeerTransportError::InvalidResponse);
                        }
                        true
                    } else {
                        false
                    };
                    Ok((response, response_verified))
                },
            )
            .await
            .map(|(response, verified)| (response, retry_after, verified))
        }

        /// Send an authenticated peer request but leave the response body as a
        /// stream. Media segments can be much larger than control-plane JSON and
        /// must apply TCP backpressure instead of being accumulated at ingress.
        #[allow(clippy::too_many_arguments)]
        pub async fn request_stream(
            &self,
            expected_node_id: &str,
            base: &str,
            method: reqwest::Method,
            path: &str,
            body: Vec<u8>,
            deadline: tokio::time::Instant,
            auth_mode: PeerAuthMode,
        ) -> Result<reqwest::Response, PeerTransportError> {
            let result = self
                .request_stream_inner(
                    expected_node_id,
                    base,
                    method,
                    path,
                    body,
                    deadline,
                    auth_mode,
                )
                .await;
            let outcome = match &result {
                Ok(response) => Some(PeerCallOutcome::Responded(response.status().as_u16())),
                Err(error) => PeerCallOutcome::failure(*error),
            };
            // This receipt proves response headers only. Stream body and
            // lifecycle authority stay with the caller's existing checks.
            if let Some(outcome) = outcome {
                self.outcomes.observe(expected_node_id, base, outcome);
            }
            result
        }

        #[allow(clippy::too_many_arguments)]
        async fn request_stream_inner(
            &self,
            expected_node_id: &str,
            base: &str,
            method: reqwest::Method,
            path: &str,
            body: Vec<u8>,
            deadline: tokio::time::Instant,
            auth_mode: PeerAuthMode,
        ) -> Result<reqwest::Response, PeerTransportError> {
            let Some(url) = peer_url(base, path) else {
                return Err(PeerTransportError::LocalUnavailable);
            };
            let Some(client) = self.client.as_ref().ok() else {
                return Err(PeerTransportError::LocalUnavailable);
            };
            let timestamp_ms = unix_ms();
            let method_name = method.as_str();
            let auth = match auth_mode {
                // A stream has no complete body to authenticate at this layer.
                PeerAuthMode::ExactRequestAndResponse
                | PeerAuthMode::ExactRequestAndMemberResponse
                | PeerAuthMode::ExactRequestWithOptionalMemberResponse => {
                    return Err(PeerTransportError::LocalUnavailable);
                }
                PeerAuthMode::ExactRequest => self.signer.sign_internal_peer_request(
                    expected_node_id,
                    timestamp_ms,
                    &uuid::Uuid::new_v4().to_string(),
                    method_name,
                    path,
                    &body,
                ),
            }
            .map_err(|_| PeerTransportError::LocalUnavailable)?;
            let mut request = signed_headers(client.request(method, url), &auth);
            if !body.is_empty() {
                request = request
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(body);
            }
            let response = tokio::time::timeout_at(deadline, request.send())
                .await
                .map_err(|_| PeerTransportError::TimedOut)?
                .map_err(|error| {
                    if error.is_timeout() {
                        PeerTransportError::TimedOut
                    } else {
                        PeerTransportError::Unreachable
                    }
                })?;
            if let Some(refusal) = authentication_refusal(response.status(), response.headers()) {
                return Err(PeerTransportError::AuthenticationRefused(refusal));
            }
            Ok(response)
        }
    }

    /// A peer's `Retry-After` in delay-seconds form, bounded to one minute. An
    /// HTTP-date or anything larger is dropped rather than relayed verbatim.
    pub fn retry_after_seconds(headers: &reqwest::header::HeaderMap) -> Option<u32> {
        headers
            .get(reqwest::header::RETRY_AFTER)?
            .to_str()
            .ok()?
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|seconds| *seconds <= 60)
    }

    pub fn signed_response_payload(status: u16, body: &[u8]) -> Vec<u8> {
        let mut payload = Vec::with_capacity(2 + body.len());
        payload.extend_from_slice(&status.to_be_bytes());
        payload.extend_from_slice(body);
        payload
    }

    fn signed_headers(
        request: reqwest::RequestBuilder,
        auth: &InternalPeerAuth,
    ) -> reqwest::RequestBuilder {
        request
            .header(NODE_HEADER, &auth.node_id)
            .header(TARGET_HEADER, &auth.target_node_id)
            .header(TIMESTAMP_HEADER, auth.timestamp_ms)
            .header(SIGNATURE_HEADER, &auth.signature)
            .header(NONCE_HEADER, &auth.nonce)
    }

    pub fn exact_auth_from_headers(headers: &axum::http::HeaderMap) -> Option<InternalPeerAuth> {
        let node_id = headers.get(NODE_HEADER)?.to_str().ok()?;
        let target_node_id = headers.get(TARGET_HEADER)?.to_str().ok()?;
        let nonce = headers.get(NONCE_HEADER)?.to_str().ok()?;
        let signature = headers.get(SIGNATURE_HEADER)?.to_str().ok()?;
        let nonce_is_canonical = nonce.len() == 36
            && uuid::Uuid::parse_str(nonce)
                .is_ok_and(|parsed| parsed.hyphenated().to_string() == nonce);
        if node_id.is_empty()
            || node_id.len() > 256
            || target_node_id.is_empty()
            || target_node_id.len() > 256
            || !nonce_is_canonical
            || signature.len() != 128
            || !signature.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return None;
        }
        Some(InternalPeerAuth {
            node_id: node_id.to_owned(),
            target_node_id: target_node_id.to_owned(),
            timestamp_ms: headers.get(TIMESTAMP_HEADER)?.to_str().ok()?.parse().ok()?,
            nonce: nonce.to_owned(),
            signature: signature.to_owned(),
        })
    }

    pub fn peer_url(base: &str, path: &str) -> Option<reqwest::Url> {
        if !path.starts_with('/') || path.contains('?') || path.contains('#') {
            return None;
        }
        let normalized = normalize_internal_http_base(base)?;
        let mut url = reqwest::Url::parse(&normalized).ok()?;
        url.set_path(path);
        Some(url)
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ResponseProof {
        Voter,
        Member,
        OptionalMember,
    }

    async fn read_then_verify<F, Fut, T>(
        response: reqwest::Response,
        deadline: tokio::time::Instant,
        max_response_bytes: usize,
        timestamp_ms: i64,
        clock: Option<(
            &plurx_core::cluster::clock::ClusterClockGuard,
            plurx_core::cluster::clock::ClockDecisionTicket,
        )>,
        verify: F,
    ) -> Result<T, PeerTransportError>
    where
        F: FnOnce(PeerResponse) -> Fut,
        Fut: Future<Output = Result<T, PeerTransportError>>,
    {
        let mut response = read_bounded(response, deadline, max_response_bytes).await?;
        // Capture t4 before even constructing the verification future.
        let received_ms = unix_ms();
        if let Some((guard, ticket)) = clock {
            let current = guard.ticket();
            if current.clock_generation != ticket.clock_generation
                || current.state_generation != ticket.state_generation
            {
                #[cfg(any(test, feature = "test-support"))]
                eprintln!(
                    "Peer diagnostic stage=clock_ticket_changed status={}",
                    response.status
                );
                return Err(PeerTransportError::InvalidResponse);
            }
            response.clock_timing = Some((timestamp_ms, received_ms, ticket));
        }
        tokio::time::timeout_at(deadline, verify(response))
            .await
            .map_err(|_| PeerTransportError::TimedOut)?
    }

    pub async fn read_bounded(
        mut response: reqwest::Response,
        deadline: tokio::time::Instant,
        max_response_bytes: usize,
    ) -> Result<PeerResponse, PeerTransportError> {
        if response
            .content_length()
            .is_some_and(|length| length > u64::try_from(max_response_bytes).unwrap_or(u64::MAX))
        {
            return Err(PeerTransportError::InvalidResponse);
        }
        let status = response.status();
        let dv_processing_header = response
            .headers()
            .get("x-plurx-dv-processing")
            .filter(|value| value.as_bytes().len() <= 4096)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let hdr10plus_header = response
            .headers()
            .get(REMOTE_START_HDR10PLUS_HEADER)
            .filter(|value| value.as_bytes().len() <= 64)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let processing_skip_header = response
            .headers()
            .get("x-plurx-processing-skip")
            .filter(|value| value.as_bytes().len() <= 4096)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let enhancement_status_header = response
            .headers()
            .get(ENHANCEMENT_STATUS_HEADER)
            .filter(|value| value.as_bytes().len() <= 4096)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let mut body = Vec::new();
        loop {
            let chunk = tokio::time::timeout_at(deadline, response.chunk())
                .await
                .map_err(|_| PeerTransportError::TimedOut)?
                .map_err(|error| {
                    if error.is_timeout() {
                        PeerTransportError::TimedOut
                    } else {
                        PeerTransportError::Unreachable
                    }
                })?;
            let Some(chunk) = chunk else {
                break;
            };
            if body.len().saturating_add(chunk.len()) > max_response_bytes {
                return Err(PeerTransportError::InvalidResponse);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(PeerResponse {
            dv_processing_header,
            hdr10plus_header,
            processing_skip_header,
            enhancement_status_header,
            status,
            body,
            clock_timing: None,
        })
    }

    pub fn deadline_after(timeout: Duration) -> tokio::time::Instant {
        tokio::time::Instant::now() + timeout
    }

    fn unix_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|duration| i64::try_from(duration.as_millis()).ok())
            .unwrap_or_default()
    }

    // END PEER CALL PRODUCTION
    #[cfg(all(test, feature = "cluster"))]
    mod tests {
        use super::*;

        /// Every transport must take the membership manager's pooled client. A
        /// client built here is a connection pool per caller, which is what made
        /// node-to-node requests redial on every use.
        #[tokio::test]
        async fn refusal_adapter_preserves_status_body_and_only_adds_actual_peer_metadata() {
            use axum::extract::Path;
            use plurx_core::cluster::membership_types::PeerAuthAdmissionRefusal;
            use tower::ServiceExt;
            let app = Router::new()
                .route(
                    "/{kind}",
                    get(|Path(kind): Path<String>| async move {
                        let result = match kind.as_str() {
                            "rate" => Some(Err(MembershipError::PeerAuthenticationAdmission(
                                PeerAuthAdmissionRefusal::RateLimited,
                            ))),
                            "capacity" => Some(Err(MembershipError::PeerAuthenticationAdmission(
                                PeerAuthAdmissionRefusal::ReplayCapacity,
                            ))),
                            "store" => Some(Err(MembershipError::Unavailable)),
                            "bad" | "fallback" | "ok" => Some(Ok(false)),
                            _ => None,
                        };
                        if let Some(result) = result {
                            let _ = observe_authorization(result);
                        }
                        if kind == "fallback" {
                            assert!(observe_authorization(Ok(true))
                                .expect("successful fallback authorization preserves its verdict"));
                        }
                        let mut headers = axum::http::HeaderMap::new();
                        // A business handler/proxy cannot spoof the private metadata.
                        if kind == "user" || kind == "ok" {
                            headers.insert(
                                AUTH_REFUSAL_HEADER,
                                axum::http::HeaderValue::from_static("rate_limited"),
                            );
                        }
                        (
                            if kind == "ok" {
                                StatusCode::OK
                            } else {
                                StatusCode::UNAUTHORIZED
                            },
                            headers,
                        )
                    }),
                )
                .layer(axum::middleware::from_fn(auth_refusal_response));
            for (kind, expected) in [
                ("rate", Some("rate_limited")),
                ("capacity", Some("replay_capacity")),
                ("store", Some("authority_unavailable")),
                ("bad", Some("invalid_proof")),
                ("user", None),
                ("fallback", None),
                ("ok", None),
            ] {
                let response = app
                    .clone()
                    .oneshot(
                        axum::http::Request::builder()
                            .uri(format!("/{kind}"))
                            .header(AUTH_REFUSAL_HEADER, "rate_limited")
                            .body(Body::empty())
                            .expect("build peer refusal adapter request"),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    if kind == "ok" {
                        StatusCode::OK
                    } else {
                        StatusCode::UNAUTHORIZED
                    }
                );
                assert_eq!(
                    response
                        .headers()
                        .get(AUTH_REFUSAL_HEADER)
                        .and_then(|value| value.to_str().ok()),
                    expected,
                    "{kind}"
                );
                assert!(
                    axum::body::to_bytes(response.into_body(), 1024)
                        .await
                        .expect("read unchanged refusal response body")
                        .is_empty(),
                    "the original empty response body is unchanged"
                );
            }
            assert!(
                !observe_authorization(Ok(false))
                    .expect("non-HTTP refusal keeps its original denial"),
                "non-HTTP callers keep the original result without panic"
            );
        }

        #[tokio::test]
        async fn simultaneous_peer_and_user_refusals_never_share_classification() {
            use axum::extract::{Path, State};
            use tower::ServiceExt;
            let app = Router::new()
                .route(
                    "/{kind}",
                    get(
                        |Path(kind): Path<String>,
                         State(barrier): State<Arc<tokio::sync::Barrier>>| async move {
                            if kind == "peer" {
                                let _ = observe_authorization(Err(MembershipError::Unavailable));
                            }
                            barrier.wait().await;
                            StatusCode::UNAUTHORIZED
                        },
                    ),
                )
                .with_state(Arc::new(tokio::sync::Barrier::new(2)))
                .layer(axum::middleware::from_fn(auth_refusal_response));
            let request = |path| {
                axum::http::Request::builder()
                    .uri(path)
                    .body(Body::empty())
                    .expect("build concurrent peer or user request")
            };
            let (peer, user) = tokio::join!(
                app.clone().oneshot(request("/peer")),
                app.oneshot(request("/user"))
            );
            assert_eq!(
                peer.unwrap()
                    .headers()
                    .get(AUTH_REFUSAL_HEADER)
                    .expect("actual peer refusal publishes its bounded classification"),
                "authority_unavailable"
            );
            assert!(!user.unwrap().headers().contains_key(AUTH_REFUSAL_HEADER));
        }

        #[test]
        fn refusal_headers_are_fixed_bounded_advisory_and_ignored_on_success() {
            use reqwest::header::{HeaderMap, HeaderValue};
            let mut headers = HeaderMap::new();
            assert_eq!(
                authentication_refusal(reqwest::StatusCode::UNAUTHORIZED, &headers),
                Some(PeerAuthRefusal::Unclassified)
            );
            for (value, expected) in [
                ("invalid_proof", PeerAuthRefusal::InvalidProof),
                ("rate_limited", PeerAuthRefusal::RateLimited),
                ("replay_capacity", PeerAuthRefusal::ReplayCapacity),
                (
                    "authority_unavailable",
                    PeerAuthRefusal::AuthorityUnavailable,
                ),
            ] {
                headers.insert(AUTH_REFUSAL_HEADER, HeaderValue::from_static(value));
                assert_eq!(
                    authentication_refusal(reqwest::StatusCode::UNAUTHORIZED, &headers),
                    Some(expected)
                );
                assert_eq!(
                    authentication_refusal(reqwest::StatusCode::OK, &headers),
                    None,
                    "a hint cannot replace successful response authentication"
                );
            }
            for value in [
                HeaderValue::from_static("unknown"),
                HeaderValue::from_str(&"x".repeat(33))
                    .expect("construct oversized but HTTP-valid refusal value"),
                HeaderValue::from_bytes(&[0xff])
                    .expect("construct opaque HTTP-valid refusal bytes"),
            ] {
                headers.insert(AUTH_REFUSAL_HEADER, value);
                assert_eq!(
                    authentication_refusal(reqwest::StatusCode::UNAUTHORIZED, &headers),
                    Some(PeerAuthRefusal::Unclassified)
                );
            }
            headers.clear();
            headers.append(
                AUTH_REFUSAL_HEADER,
                HeaderValue::from_static("rate_limited"),
            );
            headers.append(
                AUTH_REFUSAL_HEADER,
                HeaderValue::from_static("invalid_proof"),
            );
            assert_eq!(
                authentication_refusal(reqwest::StatusCode::UNAUTHORIZED, &headers),
                Some(PeerAuthRefusal::Unclassified)
            );
        }

        #[tokio::test(start_paused = true)]
        async fn passive_peer_outcomes_rank_only_the_same_origin_and_expire_without_a_timer() {
            let outcomes = PeerOutcomes::default();
            let budget = Duration::from_secs(8);
            assert_eq!(outcomes.preference("peer", "http://one", budget), 1);
            outcomes.observe("peer", "http://one", PeerCallOutcome::Responded(200));
            assert_eq!(outcomes.preference("peer", "http://one", budget), 0);
            assert_eq!(
                outcomes.preference("peer", "http://two", budget),
                1,
                "a changed endpoint has no receipt"
            );
            outcomes.observe("peer", "http://one", PeerCallOutcome::TimedOut);
            assert_eq!(outcomes.preference("peer", "http://one", budget), 2);
            outcomes.observe("peer", "http://one", PeerCallOutcome::Responded(404));
            assert_eq!(
                outcomes.preference("peer", "http://one", budget),
                0,
                "missing one artifact is a responding peer"
            );
            tokio::time::advance(budget).await;
            assert_eq!(outcomes.preference("peer", "http://one", budget), 1);
            for n in 0..100 {
                outcomes.observe(
                    &format!("peer-{n}"),
                    "http://one",
                    PeerCallOutcome::Responded(200),
                );
            }
            assert!(
                outcomes
                    .0
                    .lock()
                    .expect("read bounded passive outcome receipts")
                    .len()
                    <= 64
            );
        }

        #[tokio::test]
        async fn local_signing_or_client_failure_never_publishes_negative_peer_health() {
            let mut transport = PeerTransport::new(MembershipManager::unavailable());
            transport.client = Ok(reqwest::Client::new());
            let call = || async {
                transport
                    .request(
                        "peer",
                        "http://127.0.0.1:9",
                        reqwest::Method::GET,
                        "/internal/media/test",
                        Vec::new(),
                        deadline_after(Duration::from_secs(1)),
                        1024,
                        PeerAuthMode::ExactRequest,
                    )
                    .await
            };
            assert!(matches!(
                call().await,
                Err(PeerTransportError::LocalUnavailable)
            ));
            assert!(
                transport
                    .outcomes
                    .0
                    .lock()
                    .expect("read outcomes after local signing failure")
                    .is_empty(),
                "local signing failed before any peer call"
            );
            transport.client = Err("local client construction failed".to_owned());
            assert!(matches!(
                transport
                    .request(
                        "peer",
                        "http://127.0.0.1:9",
                        reqwest::Method::GET,
                        "/internal/media/test",
                        Vec::new(),
                        deadline_after(Duration::from_secs(1)),
                        1024,
                        PeerAuthMode::ExactRequest
                    )
                    .await,
                Err(PeerTransportError::LocalUnavailable)
            ));
            assert!(transport
                .outcomes
                .0
                .lock()
                .expect("read outcomes after missing local client")
                .is_empty());
            assert_eq!(
                PeerCallOutcome::failure(PeerTransportError::LocalUnavailable),
                None
            );
            assert_eq!(
                PeerCallOutcome::failure(PeerTransportError::TimedOut),
                Some(PeerCallOutcome::TimedOut)
            );
        }

        #[tokio::test]
        async fn an_actual_stalled_peer_body_keeps_its_typed_timeout() {
            use tokio::io::AsyncWriteExt;
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind stalled-response fixture listener");
            let address = listener
                .local_addr()
                .expect("read fixture listener address");
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener
                    .accept()
                    .await
                    .expect("accept fixture peer connection");
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n")
                    .await
                    .expect("write fixture response headers");
                std::future::pending::<()>().await;
            });
            let response = tokio::time::timeout(
                Duration::from_secs(2),
                reqwest::Client::new()
                    .get(format!("http://{address}/stalled"))
                    .send(),
            )
            .await
            .expect("peer response headers arrive within fixture budget")
            .expect("receive fixture response headers");
            let result =
                read_bounded(response, deadline_after(Duration::from_millis(50)), 1024).await;
            server.abort();
            assert!(matches!(result, Err(PeerTransportError::TimedOut)));
        }

        #[tokio::test]
        async fn holder_race_is_bounded_and_drops_losers_after_a_later_holder_wins() {
            struct Active(std::sync::Arc<std::sync::atomic::AtomicUsize>);
            impl Drop for Active {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                }
            }
            let active = Arc::new(AtomicUsize::new(0));
            let maximum = Arc::new(AtomicUsize::new(0));
            let started = Arc::new(AtomicUsize::new(0));
            {
                let requests = (0..12).map(|holder| {
                    let active = active.clone();
                    let maximum = maximum.clone();
                    let started = started.clone();
                    async move {
                        started.fetch_add(1, Ordering::SeqCst);
                        let running = active.fetch_add(1, Ordering::SeqCst) + 1;
                        maximum.fetch_max(running, Ordering::SeqCst);
                        let _active = Active(active);
                        if holder != 1 {
                            std::future::pending::<()>().await;
                        }
                        holder
                    }
                });
                let responses = race_holders(requests, deadline_after(Duration::from_secs(8)));
                futures_util::pin_mut!(responses);
                assert_eq!(
                    responses.next().await,
                    Some(1),
                    "the first holder is stalled"
                );
                assert!(maximum.load(Ordering::SeqCst) <= 4);
                assert!(started.load(Ordering::SeqCst) <= 4);
            }
            assert_eq!(
                active.load(Ordering::SeqCst),
                0,
                "no detached loser remains"
            );
        }

        #[tokio::test(start_paused = true)]
        async fn queued_holder_requests_share_the_original_absolute_deadline() {
            let started = tokio::time::Instant::now();
            let deadline = started + Duration::from_secs(8);
            let launched = Arc::new(AtomicUsize::new(0));
            let requests = (0..12).map(|_| {
                let launched = launched.clone();
                async move {
                    launched.fetch_add(1, Ordering::SeqCst);
                    tokio::time::timeout_at(deadline, std::future::pending::<()>()).await
                }
            });
            let results: Vec<_> = race_holders(requests, deadline).collect().await;
            assert!(
                results.is_empty(),
                "the lookup deadline wins over expired wire futures"
            );
            assert_eq!(
                launched.load(Ordering::SeqCst),
                4,
                "queued holders receive no fresh budget"
            );
            assert_eq!(
                tokio::time::Instant::now() - started,
                Duration::from_secs(8)
            );
        }

        #[tokio::test(start_paused = true)]
        async fn all_invalid_holders_drop_blocked_cleanup_at_the_original_lookup_deadline() {
            struct Cleanup(Arc<AtomicUsize>);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            let started = tokio::time::Instant::now();
            let deadline = started + Duration::from_secs(8);
            let cleaning = Arc::new(AtomicUsize::new(0));
            let launched = Arc::new(AtomicUsize::new(0));
            let requests = (0..12).map(|_| {
                let cleaning = cleaning.clone();
                let launched = launched.clone();
                async move {
                    launched.fetch_add(1, Ordering::SeqCst);
                    // Every peer answered, but its bytes failed validation.
                    // A Store cleanup that never completes must not keep
                    // this lookup, or its other candidate futures, alive.
                    cleaning.fetch_add(1, Ordering::SeqCst);
                    let _cleanup = Cleanup(cleaning);
                    std::future::pending::<()>().await;
                    None::<Vec<u8>>
                }
            });
            let results: Vec<_> = race_holders(requests, deadline).collect().await;
            assert!(results.is_empty());
            assert_eq!(tokio::time::Instant::now(), deadline);
            assert_eq!(launched.load(Ordering::SeqCst), 4);
            assert_eq!(
                cleaning.load(Ordering::SeqCst),
                0,
                "all blocked cleanup was canceled with the lookup"
            );
        }

        #[tokio::test(start_paused = true)]
        async fn holder_completed_after_deadline_in_one_poll_cannot_win() {
            let started = tokio::time::Instant::now();
            let budget = Duration::from_secs(8);
            let deadline = started + budget;
            let candidate = std::future::poll_fn(move |context| {
                // Advance the paused clock inside the candidate's one poll,
                // after the outer timer has already returned Pending. Poll
                // advance without awaiting its trailing yield so this models
                // synchronous validation crossing the deadline before Ready.
                let mut advancing = Box::pin(tokio::time::advance(budget));
                let _ = advancing.as_mut().poll(context);
                std::task::Poll::Ready("verified too late")
            });
            let winners: Vec<_> = race_holders([candidate], deadline).collect().await;
            assert_eq!(tokio::time::Instant::now(), deadline);
            assert!(
                winners.is_empty(),
                "a late Ready candidate must never reach installation"
            );
        }

        #[test]
        fn a_transport_never_builds_its_own_http_client() {
            let source = include_str!("cluster.rs");
            let production = source
                .split_once("// BEGIN PEER CALL IMPLEMENTATION")
                .expect("call owner section")
                .1
                .split_once("// END PEER CALL PRODUCTION")
                .expect("production boundary")
                .0;
            assert!(
                production.contains("membership.peer_http()"),
                "PeerTransport::new must take MembershipManager::peer_http()"
            );
            for built_here in ["Client::builder", "Client::new", "ClientBuilder"] {
                assert!(
                    !production.contains(built_here),
                    "peer_transport.rs builds an HTTP client with {built_here}; take \
                     MembershipManager::peer_http() so the connection pool is shared"
                );
            }
        }
        use std::convert::Infallible;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        use axum::body::Body;
        use axum::http::StatusCode;
        use axum::response::Redirect;
        use axum::routing::get;
        use axum::Router;
        use bytes::Bytes;
        use futures_util::{stream, StreamExt};

        #[test]
        fn peer_retry_after_is_bounded_delay_seconds_only() {
            let header = |value: &str| {
                let mut headers = reqwest::header::HeaderMap::new();
                headers.insert(
                    reqwest::header::RETRY_AFTER,
                    value.parse().expect("header value"),
                );
                headers
            };
            assert_eq!(retry_after_seconds(&header("2")), Some(2));
            assert_eq!(retry_after_seconds(&header("61")), None);
            assert_eq!(
                retry_after_seconds(&header("Wed, 21 Oct 2015 07:28:00 GMT")),
                None
            );
            assert_eq!(
                retry_after_seconds(&reqwest::header::HeaderMap::new()),
                None
            );
        }

        #[test]
        fn exact_header_parser_requires_a_canonical_signed_nonce() {
            let mut household = axum::http::HeaderMap::new();
            household.insert(
                axum::http::header::AUTHORIZATION,
                "Bearer household-session-token"
                    .parse()
                    .expect("household bearer"),
            );
            assert!(
                exact_auth_from_headers(&household).is_none(),
                "internal media routes must not widen a household bearer into peer authority"
            );

            let mut headers = axum::http::HeaderMap::new();
            headers.insert(NODE_HEADER, "node-a".parse().expect("node"));
            headers.insert(TARGET_HEADER, "node-b".parse().expect("target"));
            headers.insert(TIMESTAMP_HEADER, "42".parse().expect("time"));
            headers.insert(
                NONCE_HEADER,
                "123e4567-e89b-42d3-a456-426614174000"
                    .parse()
                    .expect("nonce"),
            );
            headers.insert(
                SIGNATURE_HEADER,
                "a".repeat(128).parse().expect("signature"),
            );
            assert!(exact_auth_from_headers(&headers).is_some());

            headers.insert(NONCE_HEADER, "not-a-uuid".parse().expect("invalid nonce"));
            assert!(exact_auth_from_headers(&headers).is_none());
        }

        #[tokio::test]
        async fn clock_t4_excludes_verification_delay_and_failed_proof_discards_metadata() {
            let app = Router::new().route("/clock", get(|| async { "clock body" }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("clock timing listener");
            let address = listener.local_addr().expect("clock timing address");
            let server = tokio::spawn(async move {
                axum::serve(listener, app)
                    .await
                    .expect("clock timing server");
            });
            let client = reqwest::Client::new();
            let guard = plurx_core::cluster::clock::ClusterClockGuard::new(false);
            let stamp = guard.ticket();
            let signed_t1 = unix_ms();
            let response = client
                .get(format!("http://{address}/clock"))
                .send()
                .await
                .expect("clock response");
            let response = read_then_verify(
                response,
                deadline_after(Duration::from_secs(2)),
                1024,
                signed_t1,
                Some((&guard, stamp)),
                |response| async move {
                    let (_, t4, _) = response
                        .clock_timing
                        .expect("timing captured before verification");
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    assert!(
                        unix_ms() - t4 >= 50,
                        "verification delay does not become t4"
                    );
                    Ok(response)
                },
            )
            .await
            .expect("verified clock response");
            let (t1, _, returned_stamp) = response.clock_timing.expect("verified timing");
            assert_eq!(t1, signed_t1);
            assert_eq!(returned_stamp, stamp);
            let response = client
                .get(format!("http://{address}/clock"))
                .send()
                .await
                .expect("bad proof response");
            assert_eq!(
                read_then_verify(
                    response,
                    deadline_after(Duration::from_secs(2)),
                    1024,
                    signed_t1,
                    Some((&guard, stamp)),
                    |_| async { Err::<PeerResponse, _>(PeerTransportError::InvalidResponse) }
                )
                .await
                .expect_err("failed proof discards timing"),
                PeerTransportError::InvalidResponse
            );
            server.abort();
        }

        #[tokio::test]
        async fn client_refuses_redirects_and_both_declared_and_chunked_oversized_bodies() {
            let target_hits = Arc::new(AtomicUsize::new(0));
            let hits = Arc::clone(&target_hits);
            let app = Router::new()
                .route(
                    "/redirect",
                    get(|| async { Redirect::temporary("/target") }),
                )
                .route(
                    "/target",
                    get(move || {
                        let hits = Arc::clone(&hits);
                        async move {
                            hits.fetch_add(1, Ordering::SeqCst);
                            StatusCode::OK
                        }
                    }),
                )
                .route("/declared-oversized", get(|| async { vec![b'x'; 1025] }))
                .route(
                    "/oversized",
                    get(|| async {
                        let chunks = stream::iter([
                            Ok::<Bytes, Infallible>(Bytes::from(vec![b'x'; 1024])),
                            Ok::<Bytes, Infallible>(Bytes::from_static(b"x")),
                        ]);
                        Body::from_stream(chunks)
                    }),
                )
                .route(
                    "/stalled",
                    get(|| async {
                        let chunks = stream::once(async {
                            Ok::<Bytes, Infallible>(Bytes::from_static(b"x"))
                        })
                        .chain(stream::pending::<Result<Bytes, Infallible>>());
                        Body::from_stream(chunks)
                    }),
                );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind peer transport fixture");
            let address = listener.local_addr().expect("fixture address");
            let server = tokio::spawn(async move {
                axum::serve(listener, app)
                    .await
                    .expect("serve peer transport fixture");
            });
            let transport = PeerTransport::new(MembershipManager::unavailable());
            let client = transport.client.as_ref().expect("peer client");
            let redirect = client
                .get(format!("http://{address}/redirect"))
                .send()
                .await
                .expect("request redirect fixture");
            assert_eq!(redirect.status(), StatusCode::TEMPORARY_REDIRECT);
            assert_eq!(target_hits.load(Ordering::SeqCst), 0);

            let declared_oversized = client
                .get(format!("http://{address}/declared-oversized"))
                .send()
                .await
                .expect("request declared oversized fixture");
            assert_eq!(declared_oversized.content_length(), Some(1025));
            assert_eq!(
                read_bounded(
                    declared_oversized,
                    deadline_after(Duration::from_secs(1)),
                    1024,
                )
                .await
                .expect_err("declared body above the exact budget is rejected before streaming"),
                PeerTransportError::InvalidResponse
            );

            let oversized = client
                .get(format!("http://{address}/oversized"))
                .send()
                .await
                .expect("request oversized fixture");
            assert_eq!(
                read_bounded(oversized, deadline_after(Duration::from_secs(1)), 1024)
                    .await
                    .expect_err("chunked body above the exact budget is rejected"),
                PeerTransportError::InvalidResponse
            );

            let stalled = client
                .get(format!("http://{address}/stalled"))
                .send()
                .await
                .expect("request stalled fixture");
            assert_eq!(
                read_bounded(stalled, deadline_after(Duration::from_millis(50)), 1024,)
                    .await
                    .expect_err("a stalled response body must consume no time past its deadline"),
                PeerTransportError::TimedOut
            );
            server.abort();
        }
    }
}

/// The standalone backend answers exactly as the Raft backend over an
/// unreplicated membership manager did: the answers every SQLite node gave
/// before the facade had a standalone backend.
#[cfg(all(test, feature = "cluster"))]
mod local_backend_tests {
    use super::*;
    use plurx_core::cluster::membership_types::{
        ArtworkPeerAuth, InternalPeerAuth, SharingMemberFloor,
    };
    use plurx_core::cluster::migration::status::ReplicationMonitor;
    use std::time::Duration;

    fn unreplicated() -> Cluster {
        Cluster::new(
            ServingFence::local(),
            MembershipManager::unavailable(),
            ReplicationMonitor::sqlite(),
            None,
        )
    }

    fn code<T>(result: Result<T, MembershipError>) -> Result<T, &'static str> {
        result.map_err(|error| error.code())
    }

    fn peer_auth() -> InternalPeerAuth {
        InternalPeerAuth {
            node_id: "peer".to_owned(),
            target_node_id: "local".to_owned(),
            timestamp_ms: 1,
            nonce: "nonce".to_owned(),
            signature: "00".to_owned(),
        }
    }

    #[tokio::test]
    async fn native_source_facade_observes_the_owned_boot() {
        let directory = tempfile::tempdir().expect("native store directory");
        let handle = plurx_core::storage::open_native_store_at(
            directory.path(),
            &directory.path().join("credentials.key"),
        )
        .await
        .expect("native store");
        let applied = plurx_core::store::AppliedView::authority(handle.store.clone());
        let cluster = Cluster::compose(ClusterParts::native(&handle), &applied);
        assert_eq!(
            cluster.native_source_boot(),
            Some(handle.source_authority.boot_id())
        );
        assert!(cluster
            .source_layout_available()
            .await
            .expect("native Source layout"));
        assert!(matches!(
            cluster.source_members().observe().await,
            Ok(Some(plurx_core::sharing_source_sessions::SourceAuthority::Local(proof)))
                if proof == handle.source_authority
        ));
        assert!(Cluster::local().source_members().observe().await.is_err());
    }

    #[tokio::test]
    async fn local_role_authority_and_jobs_match_an_unreplicated_membership() {
        let (local, raft) = (Cluster::local(), unreplicated());
        assert_eq!(
            local.role(),
            LocalRole {
                standing: Standing::Standalone,
                admission: Admission::Open,
            }
        );
        assert_eq!(local.role(), raft.role());
        assert_eq!(local.standing_watch().current(), Standing::Standalone);
        assert_eq!(
            code(local.admission_role().await),
            code(raft.admission_role().await)
        );
        assert_eq!(local.maintenance_active(), raft.maintenance_active());
        for configured in [false, true] {
            assert_eq!(
                local.deployment_enabled(configured),
                raft.deployment_enabled(configured)
            );
        }
        assert!(!local.quorum_managed() && local.ready());
        assert_eq!(local.quorum_managed(), raft.quorum_managed());
        assert!(local.authority().admit().is_some());
        assert_eq!(
            *local.subscribe_authority().borrow(),
            *raft.subscribe_authority().borrow()
        );
        assert!(local.try_restart_admission().await.is_some());
        assert_eq!(
            local.http_refusal("/api/v1/items").is_none(),
            raft.http_refusal("/api/v1/items").is_none()
        );
        assert_eq!(local.own_hostname(), raft.own_hostname());
        assert!(!local.clock().is_enforced());
        assert_eq!(
            local.singleton_jobs_allowed().await,
            raft.singleton_jobs_allowed().await
        );
        assert_eq!(
            local
                .job_allowed(plurx_core::store::background_jobs::JobKind::TranscodePrepare)
                .await,
            raft.job_allowed(plurx_core::store::background_jobs::JobKind::TranscodePrepare)
                .await
        );
        assert_eq!(local.jobs().clustered(), raft.jobs().clustered());
        assert_eq!(
            code(local.jobs().reconciliation_members("me").await),
            code(raft.jobs().reconciliation_members("me").await)
        );
        assert_eq!(
            code(local.jobs().artifact_workers().await),
            code(raft.jobs().artifact_workers().await)
        );
        let mut local_status = local.replication_status().await;
        let raft_status = raft.replication_status().await;
        local_status.checked_at = raft_status.checked_at;
        assert_eq!(local_status, raft_status);
    }

    #[tokio::test]
    async fn local_membership_questions_answer_or_refuse_as_before() {
        let (local, raft) = (Cluster::local(), unreplicated());
        assert_eq!(
            code(local.relay_supported_by("n").await),
            code(raft.relay_supported_by("n").await)
        );
        assert_eq!(
            code(local.live_tv_pending_nodes().await),
            code(raft.live_tv_pending_nodes().await)
        );
        assert_eq!(
            code(local.permits_live_tv_split_ingress().await),
            code(raft.permits_live_tv_split_ingress().await)
        );
        assert_eq!(
            code(local.confirm_active_voter().await),
            code(raft.confirm_active_voter().await)
        );
        assert_eq!(
            code(local.confirm_voter().await),
            code(raft.confirm_voter().await)
        );
        assert_eq!(
            code(local.confirm_member().await),
            code(raft.confirm_member().await)
        );
        assert_eq!(
            code(local.membership_status().await),
            code(raft.membership_status().await)
        );
        assert_eq!(
            code(local.node_names().await),
            code(raft.node_names().await)
        );
        assert_eq!(
            code(local.revocation_ready().await),
            code(raft.revocation_ready().await)
        );
        assert_eq!(
            code(local.revocation_activated().await),
            code(raft.revocation_activated().await)
        );
        assert_eq!(
            code(local.source_layout_available().await),
            code(raft.source_layout_available().await)
        );
        assert_eq!(
            code(local.local_source_ingress_boots().await),
            code(raft.local_source_ingress_boots().await)
        );
        assert!(local.ingress_boot_watch().is_none() && raft.ingress_boot_watch().is_none());
        assert!(matches!(
            local.watch(&["settings"]),
            plurx_core::store::TableWatch::Interval
        ));
        let (local_boot, raft_boot) = (local.sharing_boot(), raft.sharing_boot());
        local_boot.record_custody_boot(None);
        assert_eq!(
            code(local_boot.announce_custody_boot().await),
            code(raft_boot.announce_custody_boot().await)
        );
        assert_eq!(
            code(local_boot.coordinate_purposes().await),
            code(raft_boot.coordinate_purposes().await)
        );
        assert_eq!(
            local.sharing().is_clustered(),
            raft.sharing().is_clustered()
        );
        assert_eq!(
            code(
                local
                    .sharing()
                    .member_floor(SharingMemberFloor::AllSharing)
                    .await
            ),
            code(
                raft.sharing()
                    .member_floor(SharingMemberFloor::AllSharing)
                    .await
            )
        );
        assert_eq!(
            code(
                local
                    .source_members()
                    .observe()
                    .await
                    .map(|members| members.is_some())
            ),
            code(
                raft.source_members()
                    .observe()
                    .await
                    .map(|members| members.is_some())
            )
        );
        // The one deliberate difference: a standalone node has no custody
        // roster to observe, so receiver ingress registers with none, where
        // the unreplicated manager refused (its callers never asked it).
        assert_eq!(
            code(
                local
                    .receiver_members()
                    .observe()
                    .await
                    .map(|members| members.is_some())
            ),
            Ok(false)
        );
    }

    #[tokio::test]
    async fn local_peers_and_peer_calls_are_empty_or_refused_as_before() {
        let (local, raft) = (Cluster::local(), unreplicated());
        for purpose in [
            Purpose::Voters,
            Purpose::MediaWorkers,
            Purpose::Operations,
            Purpose::Artwork,
            Purpose::ClientIngress,
        ] {
            assert_eq!(
                local.peers(purpose).await.expect("local peers").all(),
                raft.peers(purpose).await.expect("unreplicated peers").all()
            );
        }
        assert!(local.operations().ingress_targets().await.is_empty());
        assert!(raft.operations().ingress_targets().await.is_empty());
        assert_eq!(
            code(local.operation_targets().await),
            code(raft.operation_targets().await)
        );
        assert_eq!(
            code(local.media_targets().await),
            code(raft.media_targets().await)
        );
        assert_eq!(
            code(local.voter_targets().await),
            code(raft.voter_targets().await)
        );
        for allow in [false, true] {
            assert_eq!(
                code(local.media_targets_for_route(allow).await),
                code(raft.media_targets_for_route(allow).await)
            );
        }
        let (local_voters, raft_voters) = (
            local.directory().voters().await.expect("local voters"),
            raft.directory()
                .voters()
                .await
                .expect("unreplicated voters"),
        );
        assert_eq!(local_voters.voter_count(), raft_voters.voter_count());
        assert_eq!(local_voters.is_clustered(), raft_voters.is_clustered());
        assert_eq!(
            local_voters
                .local_is_voter()
                .map_err(|error| error.to_string()),
            raft_voters
                .local_is_voter()
                .map_err(|error| error.to_string())
        );
        let (local_art, raft_art) = (local.artwork(), raft.artwork());
        assert_eq!(
            code(local_art.targets().await),
            code(raft_art.targets().await)
        );
        assert_eq!(code(local_art.sign("a.jpg")), code(raft_art.sign("a.jpg")));
        let proof = ArtworkPeerAuth {
            node_id: "peer".to_owned(),
            timestamp_ms: 1,
            signature: "00".to_owned(),
        };
        assert_eq!(
            code(local_art.verify("a.jpg", &proof).await),
            code(raft_art.verify("a.jpg", &proof).await)
        );
        assert_eq!(
            code(local_art.claim_repair(1, Duration::from_secs(1)).await),
            code(raft_art.claim_repair(1, Duration::from_secs(1)).await)
        );
        let (local_auth, raft_auth) = (local.authentication(), raft.authentication());
        let auth = peer_auth();
        assert_eq!(
            code(
                local_auth
                    .authorize_exact_request(&auth, "GET", "/x", b"")
                    .await
            ),
            code(
                raft_auth
                    .authorize_exact_request(&auth, "GET", "/x", b"")
                    .await
            )
        );
        assert_eq!(
            code(
                local_auth
                    .authorize_read_request(&auth, "GET", "/x", b"")
                    .await
            ),
            code(
                raft_auth
                    .authorize_read_request(&auth, "GET", "/x", b"")
                    .await
            )
        );
        assert_eq!(
            code(
                local_auth
                    .authorize_voter_request(&auth, "GET", "/x", b"")
                    .await
            ),
            code(
                raft_auth
                    .authorize_voter_request(&auth, "GET", "/x", b"")
                    .await
            )
        );
        assert_eq!(
            code(local_auth.sign_exact_response("peer", "nonce", "/x", b"")),
            code(raft_auth.sign_exact_response("peer", "nonce", "/x", b""))
        );
        // Neither sends anything: the call is refused before the wire.
        assert_eq!(
            local
                .calls()
                .clock_request("peer", "http://127.0.0.1:9")
                .await
                .err(),
            Some(calls::PeerTransportError::LocalUnavailable)
        );
        assert_eq!(
            raft.calls()
                .clock_request("peer", "http://127.0.0.1:9")
                .await
                .err(),
            Some(calls::PeerTransportError::LocalUnavailable)
        );
        let (local_obs, raft_obs) = (local.observations(), raft.observations());
        assert_eq!(local_obs.members(), raft_obs.members());
        assert_eq!(local_obs.raft(), raft_obs.raft());
        assert!(local_obs.live_wal().is_none() && raft_obs.live_wal().is_none());
        assert!(local_obs.local_transport().is_none() && raft_obs.local_transport().is_none());
        assert_eq!(
            local_obs.private_transport(1).await.err(),
            raft_obs.private_transport(1).await.err()
        );
    }

    #[tokio::test]
    async fn local_operations_and_clock_match_an_unreplicated_membership() {
        let (local, raft) = (Cluster::local().operations(), unreplicated().operations());
        assert_eq!(local.clustered(), raft.clustered());
        assert_eq!(
            code(local.fresh_targets().await),
            code(raft.fresh_targets().await)
        );
        assert_eq!(
            code(local.revocation_capable().await),
            code(raft.revocation_capable().await)
        );
        assert_eq!(code(local.topology().await), code(raft.topology().await));
        assert_eq!(
            local.hand_off_leadership_for_stop().await,
            raft.hand_off_leadership_for_stop().await
        );
        assert_eq!(
            code(local.issue_voter_token(Duration::from_secs(60)).await),
            code(raft.issue_voter_token(Duration::from_secs(60)).await)
        );
        assert_eq!(
            code(local.leave_member().await),
            code(raft.leave_member().await)
        );
        assert_eq!(
            code(local.elect_member().await),
            code(raft.elect_member().await)
        );
        assert_eq!(
            code(local.reconcile_maintenance().await),
            code(raft.reconcile_maintenance().await)
        );
        let lease = local
            .prepare_restart_claim("me", Duration::from_secs(30))
            .expect("a standalone node prepares its restart claim");
        assert!(raft
            .prepare_restart_claim("me", Duration::from_secs(30))
            .is_ok());
        assert!(local
            .prepare_maintenance_claim("me", Duration::from_secs(30))
            .is_ok());
        assert_eq!(
            code(local.commit_outage_claim(&lease).await),
            code(raft.commit_outage_claim(&lease).await)
        );
        assert_eq!(
            code(local.release_outage_claim(&lease).await),
            code(raft.release_outage_claim(&lease).await)
        );
        assert_eq!(
            code(local.release_restart_claim("me").await),
            code(raft.release_restart_claim("me").await)
        );
        let (local_rev, raft_rev) = (local.revocation(), raft.revocation());
        assert_eq!(local_rev.clustered(), raft_rev.clustered());
        assert_eq!(
            code(local_rev.claim_roster("c").await),
            code(raft_rev.claim_roster("c").await)
        );
        assert_eq!(
            code(local_rev.blockers().await),
            code(raft_rev.blockers().await)
        );
        assert_eq!(
            code(local_rev.activation_ready().await),
            code(raft_rev.activation_ready().await)
        );
        assert_eq!(
            code(local_rev.activated_locally().await),
            code(raft_rev.activated_locally().await)
        );
        assert_eq!(
            code(local_rev.claim_applied("c").await),
            code(raft_rev.claim_applied("c").await)
        );
        let mut exclusion = local_rev
            .prepare_exclusion("me", Duration::from_secs(5))
            .expect("a standalone node prepares its exclusion claim");
        assert_eq!(
            code(
                local_rev
                    .admit_exclusion(&mut exclusion, tokio::time::Instant::now())
                    .await
            ),
            code(
                raft_rev
                    .admit_exclusion(&mut exclusion, tokio::time::Instant::now())
                    .await
            )
        );
        let (local_clock, raft_clock) = (local.clock(), raft.clock());
        assert_eq!(local_clock.clustered(), raft_clock.clustered());
        assert_eq!(local_clock.leadership(), raft_clock.leadership());
        assert!(matches!(
            local_clock.change_source(),
            crate::settings_changes::SettingsChangeSource::LocalOnly
        ));
        let (local_roster, raft_roster) = (
            local_clock.roster().await.expect("local roster"),
            raft_clock.roster().await.expect("unreplicated roster"),
        );
        assert_eq!(local_roster.membership, raft_roster.membership);
        assert_eq!(local_roster.peers, raft_roster.peers);
        let auth = peer_auth();
        assert_eq!(
            code(
                local_clock
                    .roster_after_auth(&auth)
                    .await
                    .map(|roster| roster.peers)
            ),
            code(
                raft_clock
                    .roster_after_auth(&auth)
                    .await
                    .map(|roster| roster.peers)
            )
        );
        assert_eq!(
            code(
                local_clock
                    .authorize_clock_request(&auth, "GET", "/x", b"")
                    .await
            ),
            code(
                raft_clock
                    .authorize_clock_request(&auth, "GET", "/x", b"")
                    .await
            )
        );
        assert_eq!(
            code(local_clock.request_still_fresh(&auth)),
            code(raft_clock.request_still_fresh(&auth))
        );
        assert_eq!(
            code(local_clock.sign_clock_reply("peer", "n", "/x", b"")),
            code(raft_clock.sign_clock_reply("peer", "n", "/x", b""))
        );
        assert!(local_clock.same_source(&local_clock.clone()));
    }
}

/// Test peers bound to one membership, with an uncached directory like
/// the one a standalone subsystem would use.
#[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
pub struct TestPeers {
    pub transport: calls::PeerTransport,
    pub directory: Directory,
}

#[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
impl From<MembershipManager> for TestPeers {
    fn from(manager: MembershipManager) -> Self {
        let directory = Directory::new(manager.clone());
        Self {
            transport: test_calls(manager),
            directory,
        }
    }
}

#[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
pub fn test_calls(membership: MembershipManager) -> calls::PeerTransport {
    calls::PeerTransport::new(membership)
}
