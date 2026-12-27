//! Admin cluster-membership API and the narrow join-token redemption path.

use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use plurx_core::cluster::membership_types::{
    FinalizeJoinRequest, IssuedJoinToken, MembershipError, MembershipStatus,
    PeerAuthAdmissionRefusal, ProtocolChange, RedeemJoinRequest,
};
use serde::Deserialize;

use super::cluster_operations::{
    acquire_planned_outage_preflight, local_media_drain_snapshot,
    local_media_drain_snapshot_for_maintenance_resume, run_serialized_planned_outage_task,
    PlannedOutageOperation,
};
use super::error::ApiError;
use super::extract::{AdminUser, AuthUser};
use crate::cluster::IngressNode;
use crate::state::AppState;

const MAINTENANCE_PREPARATION_DURATION: Duration =
    plurx_core::cluster::timing::operations::MAINTENANCE_PREPARATION_DURATION;

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct IssueJoinTokenRequest {
    /// Short by default because the token carries the complete authority to
    /// enter the cluster. Bounds prevent a typo from minting a near-permanent
    /// credential or one that expires before it can be copied.
    pub expires_in_seconds: Option<u64>,
}

#[derive(Deserialize)]
pub struct LeaveRequest {
    /// The node id shown by the roster that the operator confirmed. Requiring
    /// it binds the destructive POST to that backend when a non-sticky load
    /// balancer routes the confirmation and action separately.
    pub node_id: String,
}

pub async fn issue_join_token(
    _admin: AdminUser,
    super::extract::RawToken(presented): super::extract::RawToken,
    State(state): State<AppState>,
    Json(request): Json<IssueJoinTokenRequest>,
) -> Result<Json<IssuedJoinToken>, ApiError> {
    // Admitting a node is minting a credential: a person does it.
    super::access_tokens::require_interactive(&presented)?;
    let seconds = request.expires_in_seconds.unwrap_or(600).clamp(60, 3_600);
    state
        .cluster
        .operations()
        .issue_voter_token(Duration::from_secs(seconds))
        .await
        .map(Json)
        .map_err(api_error)
}

pub async fn issue_learner_join_token(
    _admin: AdminUser,
    super::extract::RawToken(presented): super::extract::RawToken,
    State(state): State<AppState>,
    Json(request): Json<IssueJoinTokenRequest>,
) -> Result<Json<IssuedJoinToken>, ApiError> {
    // Admitting a node is minting a credential: a person does it.
    super::access_tokens::require_interactive(&presented)?;
    let seconds = request.expires_in_seconds.unwrap_or(600).clamp(60, 3_600);
    state
        .cluster
        .operations()
        .issue_learner_join(Duration::from_secs(seconds))
        .await
        .map(Json)
        .map_err(api_error)
}

pub async fn nodes(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<MembershipStatus>, ApiError> {
    state
        .cluster
        .membership_status()
        .await
        .map(Json)
        .map_err(api_error)
}

/// GET /api/v1/cluster/ingress — the ingresses a signed-in client may reach
/// this cluster through: this node first when it is a voter, then the other
/// voters seen recently. A standalone node lists none.
///
/// Deliberately its own route rather than a field on the public
/// `/api/v1/server`: that endpoint is what a client uses to *identify* an
/// unknown candidate before it has decided to trust it, so it never carries a
/// credential, and the cluster's ingress list is not something an anonymous
/// prober should be able to enumerate. Every signed-in household member may
/// read it — they already reach these hosts when a stream is placed there.
///
/// Origins and host names only. Each origin is the one its node publishes for
/// clients (`cluster.client_url`, or derived from `cluster.advertise_host`),
/// not the one peers use, and each label is that node's short host name. This
/// never names a node id, a Raft address, or a private port; §7.2 forbids
/// exposing an internal address to a client, and what an operator publishes
/// here is the same address a browser would already use.
pub async fn ingress(
    _viewer: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ClusterIngress>, ApiError> {
    Ok(Json(ClusterIngress::of(
        state.cluster.operations().ingress_targets().await,
    )))
}

/// Bounded on the way out. A client walks this list one entry at a time on a
/// transport failure, so an unbounded cluster would turn one failed stream
/// into an unbounded retry ladder.
const MAX_ADVERTISED_INGRESSES: usize = 8;

/// `node_urls` is what shipped clients decode; `nodes` is the same list, in
/// the same order, with a name for each.
#[derive(serde::Serialize)]
pub struct ClusterIngress {
    pub node_urls: Vec<String>,
    pub nodes: Vec<ClusterIngressNode>,
}

#[derive(serde::Serialize)]
pub struct ClusterIngressNode {
    pub url: String,
    pub label: String,
}

impl ClusterIngress {
    fn of(targets: Vec<IngressNode>) -> Self {
        let nodes = targets
            .into_iter()
            .take(MAX_ADVERTISED_INGRESSES)
            .map(|IngressNode { url, label }| ClusterIngressNode { url, label })
            .collect::<Vec<_>>();
        Self {
            node_urls: nodes.iter().map(|node| node.url.clone()).collect(),
            nodes,
        }
    }
}

/// Narrow the cluster onto the learner protocol.
///
/// This is the one step that makes a previously compatible binary unable to
/// boot here, so it is deliberately explicit, admin-only, and separate from
/// deploying the binary that supports it. `GET /cluster/nodes` reports the
/// active range and which nodes are not ready yet.
pub async fn activate_learner_protocol(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<ProtocolChange>, ApiError> {
    state
        .cluster
        .operations()
        .enable_learner_protocol()
        .await
        .map(Json)
        .map_err(api_error)
}

/// Widen the cluster back to the pre-learner protocol for a degraded rollback.
pub async fn deactivate_learner_protocol(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<ProtocolChange>, ApiError> {
    state
        .cluster
        .operations()
        .disable_learner_protocol()
        .await
        .map(Json)
        .map_err(api_error)
}

pub async fn remove_node(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(node_id): Path<String>,
) -> Result<Json<MembershipStatus>, ApiError> {
    state
        .cluster
        .operations()
        .remove_member(&node_id)
        .await
        .map(Json)
        .map_err(api_error)
}

pub async fn promote_node(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(node_id): Path<String>,
) -> Result<Json<MembershipStatus>, ApiError> {
    state
        .cluster
        .operations()
        .promote_member(&node_id)
        .await
        .map(Json)
        .map_err(api_error)
}

pub async fn enter_maintenance(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(node_id): Path<String>,
) -> Result<Json<MembershipStatus>, ApiError> {
    enter_maintenance_here(state, node_id).await
}

/// Enter maintenance on this process. The caller is either this node's own
/// admin route or the signed intake request another node forwarded here on
/// an admin's behalf (`activity_controls`): either way the process being
/// fenced is the one preparing its fence.
pub(crate) async fn enter_maintenance_here(
    state: AppState,
    node_id: String,
) -> Result<Json<MembershipStatus>, ApiError> {
    if node_id != state.node_id {
        // Preserve the unclustered API contract: SQLite has no maintenance
        // target at all, which is more fundamental than a route-id mismatch.
        state.cluster.membership_status().await.map_err(api_error)?;
        return Err(ApiError::typed(
            StatusCode::CONFLICT,
            "maintenance_node_mismatch",
            "open the target node directly; maintenance must be prepared by the process being fenced",
        ));
    }
    let operations = state.cluster.operations();
    run_serialized_planned_outage_task(&operations, async move {
        if state.cluster.maintenance_active() {
            return state.cluster.membership_status().await.map(Json).map_err(api_error);
        }
        let (mut lease, preflight) = acquire_planned_outage_preflight(
            &state,
            &node_id,
            MAINTENANCE_PREPARATION_DURATION,
            PlannedOutageOperation::Maintenance,
        )
        .await?;
        let preflight_failure = preflight
            .maintenance
            .iter()
            .find(|verdict| verdict.node_id == state.node_id)
            .map_or_else(
                || Some("the target is absent from the direct cluster observations".to_owned()),
                |readiness| {
                    (!readiness.safe_to_enter).then(|| {
                        let reason = readiness
                            .blockers
                            .first()
                            .map(|finding| finding.message.as_str())
                            .unwrap_or(
                                "the direct maintenance preflight did not prove this target safe",
                            );
                        format!("maintenance is not safe for this target: {reason}")
                    })
                },
            );
        if let Some(message) = preflight_failure {
            lease.release().await;
            return Err(ApiError::typed(
                StatusCode::CONFLICT,
                "maintenance_preflight_unsafe",
                message,
            ));
        }
        let local_expiry = lease
            .claim()
            .preparation_expiry_unix_ms(MAINTENANCE_PREPARATION_DURATION);
        let local_fence = if let Some(local_expiry) = local_expiry {
            state.cluster.operations().prepare_maintenance_fence(local_expiry)
                .await
        } else {
            None
        };
        let Some(local_fence) = local_fence else {
            lease.release().await;
            return Err(ApiError::typed(
                StatusCode::CONFLICT,
                "maintenance_preparation_expired",
                "maintenance preparation expired while the replicated lease was being committed; run preflight again",
            ));
        };
        lease.arm_local_fence(local_fence);
        if !state.cluster.operations().settle_outage_admissions(local_fence, &state.shutdown)
            .await
        {
            lease.release().await;
            return Err(ApiError::typed(
                StatusCode::CONFLICT,
                "maintenance_preparation_expired",
                "maintenance preparation expired before pre-existing admissions settled; run preflight again",
            ));
        }
        let (_active_sessions, _owned_work, drain) = local_media_drain_snapshot(&state).await;
        if !drain.new_admissions_blocked {
            lease.release().await;
            return Err(ApiError::typed(
                StatusCode::CONFLICT,
                "maintenance_preparation_expired",
                "maintenance preparation expired before pre-existing admissions settled; run preflight again",
            ));
        }
        let operations = state.cluster.operations();
        match operations.commit_maintenance(&node_id, lease.claim()).await {
            Ok(status) => {
                lease.disarm();
                Ok(Json(status))
            }
            Err(error) => {
                let error = api_error(error);
                // First publish a permanent exact-claim cancellation and
                // delete the lease in one ordered transaction. A disconnected
                // maintenance transaction can then only have consumed the
                // claim before this barrier; if it arrives afterwards, its
                // lease predicate is false and the transaction is a no-op.
                match lease.release_replicated_claim().await {
                    Ok(()) => match operations.reconcile_maintenance().await {
                        Ok(true) => {
                            // The response path failed after the transaction
                            // became durable. Keep the local drain and let the
                            // replicated maintenance row own the lifecycle.
                            lease.disarm();
                        }
                        Ok(false) => lease.release().await,
                        Err(reconcile_error) => {
                            tracing::warn!(
                                %reconcile_error,
                                "maintenance commit outcome is unknown after exact release; retaining the local fence until expiry"
                            );
                            // A failed linearizable read cannot authorize
                            // unfencing. The process-local deadline remains the
                            // bounded recovery owner.
                            lease.disarm();
                        }
                    },
                    Err(release_error) => {
                        tracing::warn!(
                            ?release_error,
                            "maintenance claim release is unresolved; retaining local and replicated fences"
                        );
                        // Leave the exact token armed. Shutdown keeps it
                        // closed; other definitive failures retain the bounded
                        // local fence until its replicated lease expires.
                    }
                }
                Err(error)
            }
        }
    })
    .await
}

pub async fn exit_maintenance(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(node_id): Path<String>,
) -> Result<Json<MembershipStatus>, ApiError> {
    exit_maintenance_here(state, node_id).await
}

/// Leave maintenance on this process; see [`enter_maintenance_here`].
pub(crate) async fn exit_maintenance_here(
    state: AppState,
    node_id: String,
) -> Result<Json<MembershipStatus>, ApiError> {
    if node_id != state.node_id {
        state.cluster.membership_status().await.map_err(api_error)?;
        return Err(ApiError::typed(
            StatusCode::CONFLICT,
            "maintenance_node_mismatch",
            "maintenance can be cleared only by the running target process",
        ));
    }
    let operations = state.cluster.operations();
    run_serialized_planned_outage_task(&operations, async move {
        if !state.cluster.maintenance_active() {
            let status = state.cluster.membership_status().await.map_err(api_error)?;
            if status
                .nodes
                .iter()
                .any(|node| node.node_id == node_id && node.maintenance)
            {
                return Err(ApiError::typed(
                    StatusCode::CONFLICT,
                    "maintenance_resume_unsafe",
                    "the running target has not acknowledged its maintenance fence",
                ));
            }
            return Ok(Json(status));
        }
        let (active_sessions, drain) =
            local_media_drain_snapshot_for_maintenance_resume(&state).await;
        if !drain.drained {
            return Err(ApiError::typed(
                StatusCode::CONFLICT,
                "maintenance_resume_unsafe",
                "the running target still has local media work or an admission in flight",
            ));
        }
        let status = state
            .cluster
            .operations()
            .resume_member(&node_id)
            .await
            .map_err(api_error)?;
        state
            .cluster
            .operations()
            .cancel_maintenance_fence(active_sessions)
            .await;
        Ok(Json(status))
    })
    .await
}

pub async fn force_election(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<MembershipStatus>, ApiError> {
    state
        .cluster
        .operations()
        .elect_member()
        .await
        .map(Json)
        .map_err(api_error)
}

/// Permanently remove this voter, then ask the daemon to drain and exit.
/// Membership removal is synchronous; shutdown is signalled only after the
/// Raft change has committed, so a refused leave keeps serving normally.
pub async fn leave(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(request): Json<LeaveRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if request.node_id != state.node_id {
        return Err(api_error(MembershipError::LeaveNodeMismatch));
    }
    state
        .cluster
        .operations()
        .leave_member()
        .await
        .map_err(api_error)?;
    state.shutdown.cancel();
    Ok(Json(serde_json::json!({
        "leaving": true,
        "node_id": state.node_id,
    })))
}

#[cfg(test)]
async fn require_no_owned_media_sessions(state: &AppState, node_id: &str) -> Result<(), ApiError> {
    let now_ms = crate::media_sessions::unix_ms();
    state.store.maintain_media_sessions(now_ms).await?;
    if state
        .store
        .owned_media_sessions(node_id, now_ms)
        .await?
        .is_empty()
    {
        Ok(())
    } else {
        Err(ApiError::typed(
            StatusCode::CONFLICT,
            "media_sessions_active",
            "release or move this node's active media sessions before removing it",
        ))
    }
}

/// The join token's SHA-256 digest is the credential for this route. The fresh
/// node decodes the full bearer locally and sends only proof of possession, so
/// the cluster secrets inside it never cross the public HTTP listener.
/// Requiring an account token would make a fresh node impossible to admit;
/// accepting either would widen the admin token into a node credential.
pub async fn redeem_join(
    State(state): State<AppState>,
    Json(request): Json<RedeemJoinRequest>,
) -> Result<StatusCode, ApiError> {
    state
        .cluster
        .operations()
        .redeem_voter(&request)
        .await
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(api_error)
}

pub async fn redeem_learner_join(
    State(state): State<AppState>,
    Json(request): Json<RedeemJoinRequest>,
) -> Result<StatusCode, ApiError> {
    state
        .cluster
        .operations()
        .redeem_learner_join(&request)
        .await
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(api_error)
}

pub async fn finalize_join(
    State(state): State<AppState>,
    Json(request): Json<FinalizeJoinRequest>,
) -> Result<StatusCode, ApiError> {
    state
        .cluster
        .operations()
        .finalize_voter(&request)
        .await
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(api_error)
}

pub async fn finalize_learner_join(
    State(state): State<AppState>,
    Json(request): Json<FinalizeJoinRequest>,
) -> Result<StatusCode, ApiError> {
    state
        .cluster
        .operations()
        .finalize_learner_join(&request)
        .await
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(api_error)
}

pub(crate) fn api_error(error: MembershipError) -> ApiError {
    let status = match error {
        // Peer authorization normally normalizes these to its original denial
        // before this admin adapter. If propagated here, report unavailable
        // local admission capacity, never a new admin authentication failure.
        MembershipError::PeerAuthenticationAdmission(
            PeerAuthAdmissionRefusal::RateLimited | PeerAuthAdmissionRefusal::ReplayCapacity,
        ) => StatusCode::SERVICE_UNAVAILABLE,
        MembershipError::ClockUnbounded(_) => StatusCode::SERVICE_UNAVAILABLE,
        MembershipError::Unavailable => StatusCode::CONFLICT,
        MembershipError::InvalidToken
        | MembershipError::Incompatible
        | MembershipError::InvalidHttpEndpoint => StatusCode::BAD_REQUEST,
        MembershipError::HttpEndpointInUse | MembershipError::NodeIdentityInUse => {
            StatusCode::CONFLICT
        }
        MembershipError::ExpiredToken => StatusCode::GONE,
        MembershipError::ReusedToken
        | MembershipError::ReservedToken
        | MembershipError::MembershipUpgradeRequired
        // Not "you asked the wrong node" and not "already active": a specific
        // set of nodes is behind, and the message names them.
        | MembershipError::LearnerProtocolUpgradeRequired(_)
        | MembershipError::LearnerProtocolInUse { .. }
        // Same shape: a named set of nodes is in the way, and none of them
        // will be in the way forever.
        | MembershipError::JoinInFlight(_)
        | MembershipError::LearnerProtocolNodeAbsent { .. }
        // A compare-and-swap this caller lost. Nothing is broken and the
        // request is worth repeating against a re-read status.
        | MembershipError::ProtocolRangeChanged
        // The node is real and the roster lists it; this release has no
        // removal path for a member with no vote. Not a 404.
        | MembershipError::NonVoterRemovalUnsupported(_)
        | MembershipError::PromotionRequiresLearner(_)
        | MembershipError::LearnerNotReady(_)
        | MembershipError::VoterStoragePreflight { .. }
        | MembershipError::LearnerLifecyclePending(_)
        // The cluster is fine and the request is well formed; the protocol
        // that admits a learner has simply not been activated yet.
        | MembershipError::LearnerProtocolInactive
        | MembershipError::RemovalPending(_)
        | MembershipError::LeaderRemoval
        | MembershipError::SelfRemovalRequiresLeave
        | MembershipError::LeaveNodeMismatch
        | MembershipError::LocalNodeNotActive
        | MembershipError::QuorumLoss
        | MembershipError::MaintenanceConflict(_)
        | MembershipError::ClusterOperationPending
        | MembershipError::MaintenanceWouldLoseQuorum(_)
        | MembershipError::MaintenanceResumeUnsafe(_)
        | MembershipError::ElectionQuorumUnavailable
        | MembershipError::ElectionCandidateUnavailable
        | MembershipError::ElectionLifecyclePending
        | MembershipError::ActiveMediaSessions
        | MembershipError::OfflineWork(_) => StatusCode::CONFLICT,
        MembershipError::NodeNotFound => StatusCode::NOT_FOUND,
        // Distinct from the roster refusals above: nothing is wrong with the
        // request, there is simply no leader to commit it right now.
        MembershipError::LeaderUnavailable
        | MembershipError::LeaderChanged(_)
        // Clears on its own once the restored leader publishes a snapshot.
        | MembershipError::RestoredImageNotTransferable
        | MembershipError::Internal(_) => StatusCode::SERVICE_UNAVAILABLE,
    };
    ApiError::typed(status, error.code(), error.to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use plurx_core::domain::MediaSessionActivation;
    use plurx_core::store::SqliteStore;

    use super::*;

    #[test]
    fn ingress_keeps_node_urls_and_names_the_same_nodes_within_the_cap() {
        let nodes = |count: usize| {
            (1..=count)
                .map(|id| IngressNode {
                    url: format!("https://media{id}.lan:32443"),
                    label: format!("lab{id}"),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            serde_json::to_value(ClusterIngress::of(nodes(2))).expect("ingress JSON"),
            serde_json::json!({
                "node_urls": ["https://media1.lan:32443", "https://media2.lan:32443"],
                "nodes": [
                    { "url": "https://media1.lan:32443", "label": "lab1" },
                    { "url": "https://media2.lan:32443", "label": "lab2" },
                ],
            })
        );
        let capped = ClusterIngress::of(nodes(MAX_ADVERTISED_INGRESSES + 1));
        assert_eq!(capped.node_urls.len(), MAX_ADVERTISED_INGRESSES);
        assert_eq!(capped.nodes.len(), MAX_ADVERTISED_INGRESSES);
        assert_eq!(
            capped.nodes[0].label, "lab1",
            "the answering node is first, so the cap keeps it"
        );
    }

    #[cfg(all(feature = "cluster", target_os = "linux"))]
    const INGRESS_FIXTURE_HOSTNAME: &str = "lab1";

    /// A real voter publishes its client origin at startup and offers itself.
    #[cfg(all(feature = "cluster", target_os = "linux"))]
    #[test]
    fn a_voter_lists_its_own_published_client_origin() {
        // A node takes its name from the process environment, so the fixture
        // runs in a child of its own rather than renaming every other test.
        const HOSTNAME: &str = "PLURX_NODE_HOSTNAME";
        if std::env::var(HOSTNAME).as_deref() != Ok(INGRESS_FIXTURE_HOSTNAME) {
            let thread = std::thread::current();
            // Captured, because the child prints its own `test ... ok` line and
            // the shard runner counts every such line it sees.
            let child = std::process::Command::new(std::env::current_exe().expect("test binary"))
                .args([thread.name().expect("test name"), "--exact", "--nocapture"])
                .env(HOSTNAME, INGRESS_FIXTURE_HOSTNAME)
                .output()
                .expect("named ingress fixture");
            assert!(
                child.status.success(),
                "named ingress fixture failed: {}\n{}\n{}",
                child.status,
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr)
            );
            return;
        }
        // The replicated voter fixture overflows tokio's 2 MiB worker stack in
        // a debug build, so run it on 8 MiB threads like the other voter tests.
        let worker = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(4)
                    .thread_stack_size(8 * 1024 * 1024)
                    .enable_all()
                    .build()
                    .expect("ingress fixture runtime")
                    .block_on(Box::pin(voter_ingress_fixture()));
            })
            .expect("ingress fixture thread");
        if let Err(panic) = worker.join() {
            std::panic::resume_unwind(panic);
        }
    }

    #[cfg(all(feature = "cluster", target_os = "linux"))]
    async fn voter_ingress_fixture() {
        const ORIGIN: &str = "https://media1.lan:32443";
        let root = crate::test_tempdir().expect("ingress fixture");
        let mut config = crate::owned_cluster_config(&root.path().join("database"));
        config.cluster.client_url = ORIGIN.to_owned();
        crate::canonicalize_storage_roots(&mut config).expect("storage preflight");
        let selected = crate::sharing_fixture_clock::select_applied_singleton(&config)
            .await
            .expect("actual replicated voter");
        let state = AppState::from_selected_store_for_test(
            &config,
            &selected,
            crate::create_dirs_for_config(&config).expect("state directories"),
        );
        let listed = ClusterIngress::of(state.cluster.operations().ingress_targets().await);
        assert_eq!(listed.node_urls, [ORIGIN]);
        assert_eq!(listed.nodes[0].label, INGRESS_FIXTURE_HOSTNAME);
        // The replicated row is what every other voter lists this node from.
        assert_eq!(
            selected
                .local_client()
                .expect("local client")
                .execute(
                    "UPDATE cluster_node_client_origin SET origin = origin \
                     WHERE node_id = $1 AND origin = $2",
                    hiqlite::params!(selected.identity.node_id.as_str(), ORIGIN),
                )
                .await
                .expect("published origin"),
            1
        );
        state.shutdown.cancel();
        drop(state);
        selected.shutdown().await.expect("voter shutdown");
    }

    #[test]
    fn propagated_peer_admission_refusals_are_service_unavailable_with_exact_codes() {
        for (refusal, expected_code) in [
            (
                PeerAuthAdmissionRefusal::RateLimited,
                "cluster_peer_auth_rate_limited",
            ),
            (
                PeerAuthAdmissionRefusal::ReplayCapacity,
                "cluster_peer_auth_replay_capacity",
            ),
        ] {
            match api_error(MembershipError::PeerAuthenticationAdmission(refusal)) {
                ApiError::Typed { status, code, .. } => {
                    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
                    assert_eq!(code, expected_code);
                }
                other => panic!("unexpected propagated admission error: {other:?}"),
            }
        }
    }

    fn state() -> AppState {
        let root = crate::test_temp_path(format!("plurx-cluster-route-{}", uuid::Uuid::new_v4()));
        crate::test_state::new(
            "test".to_owned(),
            Arc::new(SqliteStore::open_in_memory().expect("session store")),
            crate::state::Dirs {
                artwork: root.join("artwork"),
                transcode: root.join("transcode"),
                cache: root.join("cache"),
                subs: root.join("subs"),
                runtime_cache: root.join("runtime"),
                renditions: root.join("renditions"),
            },
            "test-node".to_owned(),
            Default::default(),
            Default::default(),
            Arc::new(crate::logbuf::LogBuffer::new(64)),
        )
    }

    #[tokio::test]
    async fn node_removal_is_blocked_while_it_owns_a_live_media_session() {
        let state = state();
        assert!(require_no_owned_media_sessions(&state, "test-node")
            .await
            .is_ok());
        let user = state
            .store
            .create_user("session-owner", "hash", false)
            .await
            .expect("create session owner");
        let now_ms = crate::media_sessions::unix_ms();
        let activation = MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id: "00000000-0000-4000-8000-0000000000c1".to_owned(),
            session_id: "00000000-0000-4000-8000-0000000000d1".to_owned(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            playback_id: "player-a".to_owned(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: "test-node".to_owned(),
            recipe_json: "{}".to_owned(),
            response_json: "{}".to_owned(),
            publication_ready_at_ms: plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
            media_origin_ms: 0,
            now_ms,
            lease_expires_at_ms: now_ms.saturating_add(12_000),
        };
        state
            .store
            .activate_media_session(&activation)
            .await
            .expect("activate media route")
            .expect("media route outcome");
        state
            .store
            .settle_media_session_activation(
                &activation,
                plurx_core::domain::MediaSessionActivationSettlement::Confirm {
                    publication_ready_at_ms: 0,
                },
                now_ms,
            )
            .await
            .expect("confirm media route")
            .expect("confirmed media route");

        match require_no_owned_media_sessions(&state, "test-node")
            .await
            .expect_err("owned session must fence removal")
        {
            ApiError::Typed { status, code, .. } => {
                assert_eq!(status, StatusCode::CONFLICT);
                assert_eq!(code, "media_sessions_active");
            }
            error => panic!("unexpected removal error: {error:?}"),
        }
    }

    #[test]
    fn maintenance_composes_the_direct_restart_fence_and_local_inventory() {
        let source = include_str!("cluster.rs")
            .split_once("\n#[cfg(test)]\nmod tests {")
            .expect("test module")
            .0;
        let enter = source
            .split_once("pub async fn enter_maintenance(")
            .expect("enter maintenance")
            .1
            .split_once("pub async fn exit_maintenance(")
            .expect("enter maintenance end")
            .0;
        let claim = enter
            .find("acquire_planned_outage_preflight")
            .expect("replicated planned-outage lease");
        let bound = enter
            .find("preparation_expiry_unix_ms")
            .expect("committed lease bounds local fence");
        let begin = enter
            .find(".prepare_maintenance_fence(local_expiry)")
            .expect("maintenance fence begins");
        let wait = enter
            .find(".settle_outage_admissions(local_fence, &state.shutdown)")
            .expect("in-flight admissions settle");
        let commit = enter
            .find(".commit_maintenance(&node_id, lease.claim())")
            .expect("durable maintenance commit");
        let exact_release = enter
            .find("lease.release_replicated_claim().await")
            .expect("ordered exact release barrier");
        let reconcile = enter
            .find(".reconcile_maintenance().await")
            .expect("post-release maintenance reconciliation");
        assert!(claim < bound && bound < begin && begin < wait && wait < commit);
        assert!(
            commit < exact_release && exact_release < reconcile,
            "an ambiguous maintenance write must be fenced by exact release before reconciliation"
        );
        assert!(enter.contains("PlannedOutageOperation::Maintenance"));
        assert!(enter.contains("if !drain.new_admissions_blocked"));
        assert!(enter.contains("lease.release().await"));
        assert!(enter.contains("lease.disarm()"));
        let guard_source = include_str!("cluster_operations.rs")
            .split_once("pub(crate) async fn release(mut self)")
            .expect("planned-outage guard release")
            .1
            .split_once("pub(crate) fn disarm")
            .expect("planned-outage guard release end")
            .0;
        let replicated_release = guard_source
            .find("release_replicated_claim().await")
            .expect("exact replicated release");
        let local_unfence = guard_source
            .find("cancel_local_fence(0).await")
            .expect("local serving unfence");
        assert!(
            replicated_release < local_unfence,
            "the guard must release the exact replicated claim before local unfencing"
        );
        assert!(enter.contains("node_id != state.node_id"));
        assert!(enter.contains(".maintenance"));
        assert!(!enter.contains("candidate_node_id"));
        assert!(!enter.contains("safe_to_restart_one"));

        let exit = source
            .split_once("pub async fn exit_maintenance(")
            .expect("exit maintenance")
            .1
            .split_once("pub async fn force_election(")
            .expect("exit maintenance end")
            .0;
        assert!(exit.contains("if !state.cluster.maintenance_active()"));
        assert!(
            exit.find("local_media_drain_snapshot_for_maintenance_resume(&state)")
                .expect("resume-specific local inventory")
                < exit
                    .find(".resume_member(&node_id)")
                    .expect("durable resume"),
            "local direct streams and offline work must drain before the durable fence clears"
        );
        assert!(exit.contains("node_id != state.node_id"));
        assert!(
            exit.find(".resume_member(&node_id)")
                .expect("durable resume")
                < exit
                    .find(".cancel_maintenance_fence(active_sessions)")
                    .expect("local unfence")
        );

        // The route keeps the order, and each facade operation keeps the
        // original fence or replicated membership action behind that order.
        let operations = include_str!("../../../plurxd-cluster/src/cluster.rs");
        for (operation, action) in [
            (
                "prepare_maintenance_fence",
                ".begin_maintenance_preparation_until(expires_at_unix_ms)",
            ),
            (
                "settle_outage_admissions",
                ".wait_for_restart_admissions_until(token, shutdown)",
            ),
            ("commit_maintenance", ".enter_maintenance(node_id, lease)"),
            (
                "reconcile_maintenance",
                ".reconcile_local_maintenance_commit()",
            ),
            ("resume_member", ".exit_maintenance(node_id)"),
            (
                "cancel_maintenance_fence",
                ".cancel_current_maintenance_preparation(active_sessions)",
            ),
        ] {
            let method = operations
                .split_once(&format!("async fn {operation}("))
                .expect("maintenance operation")
                .1
                .split_once("\n        }")
                .expect("operation end")
                .0;
            assert!(method.contains(action), "{operation} must call {action}");
        }

        let inventory = include_str!("cluster_operations.rs")
            .split_once("async fn local_media_sessions")
            .expect("local work inventory")
            .1
            .split_once("fn media_drain_status")
            .expect("local work inventory end")
            .0;
        for owner in ["state.transcode", "state.streams", "state.offline"] {
            assert!(
                inventory.contains(owner),
                "missing {owner} from direct drain"
            );
        }
    }
}
