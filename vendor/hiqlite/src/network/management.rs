use crate::NodeId;
use crate::app_state::{AppState, RaftType};
use crate::network::{
    AppStateExt, Error, fmt_ok, get_payload, validate_secret, validate_secret_value,
};
use crate::{Node, helpers};
use axum::Json;
use axum::body;
use axum::body::Body;
use axum::extract::{Extension, Path};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get};
use openraft::error::{CheckIsLeaderError, ForwardToLeader, RaftError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::time;
use tracing::{debug, error, info, warn};

#[derive(Debug, Serialize, Deserialize)]
pub struct LearnerReq {
    pub node_id: u64,
    pub addr_api: String,
    pub addr_raft: String,
}

#[cfg(feature = "sqlite")]
macro_rules! membership_params {
    ($($value:expr),* $(,)?) => { vec![$(crate::Param::from($value)),*] };
}

/// Asks only that a membership already in place be proved and its intent
/// released. The repeat of a lost request carries it, so that a member removed
/// in the meantime is not proposed again. A vote whose change stopped at its
/// joint entry is in place, and is finished first. Checked under `raft_lock`.
pub const HEADER_NAME_RECONCILE_MEMBERSHIP: &str = "X-RECONCILE-MEMBERSHIP";

async fn refuse_reconciling_absent_member(
    state: &AppStateExt,
    raft_type: &RaftType,
    headers: &HeaderMap,
    node: &Node,
    voter: bool,
) -> Result<(), Error> {
    if !headers.contains_key(HEADER_NAME_RECONCILE_MEMBERSHIP) {
        return Ok(());
    }
    let metrics = helpers::get_raft_metrics(state, raft_type).await;
    let members = &metrics.membership_config;
    if members.membership().get_node(&node.id) == Some(node)
        && (!voter || members.voter_ids().any(|id| id == node.id))
    {
        return Ok(());
    }
    Err(Error::Config(
        "the membership to reconcile is not in place".into(),
    ))
}

/// A committed SQL intent freezes the admission evidence until a separate
/// committed membership entry reaches the requested outcome. Errors deliberately
/// retain the intent; elapsed time is never evidence that an ambiguous Raft
/// mutation did not commit.
#[cfg(feature = "sqlite")]
struct SharingMembershipIntent {
    raft_id: i64,
    attempt_id: String,
}

#[cfg(feature = "sqlite")]
async fn sharing_membership_write(
    state: &AppStateExt,
    sql: String,
    params: crate::Params,
) -> Result<usize, Error> {
    use crate::store::state_machine::sqlite::state_machine::{Query, QueryWrite};
    let response = state
        .raft_db
        .client_write(QueryWrite::Transaction(vec![Query {
            sql: sql.into(),
            params,
        }]))
        .await?;
    let crate::Response::Transaction(results) = response.data else {
        return Err(Error::Config(
            "unexpected membership intent response".into(),
        ));
    };
    let results = results?;
    let [result] = results.as_slice() else {
        return Err(Error::Config("unexpected membership intent result".into()));
    };
    result
        .as_ref()
        .copied()
        .map_err(|error| Error::Config(format!("membership intent refused: {error}").into()))
}

#[cfg(feature = "sqlite")]
async fn sharing_membership_claim(
    state: &AppStateExt,
    raft_type: &RaftType,
    node: &Node,
    operation: &str,
) -> Result<Option<SharingMembershipIntent>, Error> {
    if *raft_type != RaftType::Sqlite {
        return Ok(None);
    }
    let mut rows=crate::query::query_consistent_local(&state.raft_db.raft,state.raft_db.log_statements,state.raft_db.read_pool.clone(),
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name='item_identity_watermark') OR EXISTS (SELECT 1 FROM sqlite_master schema JOIN pragma_table_info(schema.name) info WHERE schema.type='table' AND schema.name IN ('media_session_requests','media_playback_pointers','media_sessions','media_session_preparations','media_playback_desired','media_session_producer_recovery','library_channel_session_recipes','media_session_requests_principal_new','media_playback_pointers_principal_new','media_sessions_principal_new','media_session_preparations_principal_new','media_playback_desired_principal_new','media_session_producer_recovery_principal_new','library_channel_session_recipes_principal_new') AND info.name IN ('owner_key','principal_kind','share_grant_id','share_viewer_key')) OR EXISTS (SELECT 1 FROM sqlite_master WHERE name='cluster_sharing_membership_intents') AS installed",membership_params!()).await?;
    let installed = rows
        .first_mut()
        .ok_or_else(|| Error::Config("missing sharing schema observation".into()))?
        .try_get::<i64>("installed")?;
    if installed == 0 {
        return Ok(None);
    }
    let raft_id = i64::try_from(node.id)
        .map_err(|_| Error::Config("membership target exceeds SQL identity range".into()))?;
    if raft_id <= 0
        || [&node.addr_api, &node.addr_raft].iter().any(|address| {
            address.is_empty() || address.len() > 512 || address.chars().any(char::is_control)
        })
    {
        return Err(Error::Config("invalid sharing membership target".into()));
    }
    // A partial installation must not turn an INSERT into an unguarded proof.
    let mut guards = vec![
        "cluster_sharing_principal_membership_claim_guard".to_owned(),
        "cluster_sharing_catalogue_membership_claim_guard".to_owned(),
        "cluster_sharing_membership_intent_update_guard".to_owned(),
    ];
    for table in [
        "cluster_nodes",
        "cluster_node_capabilities",
        "cluster_sharing_join_declarations",
        "cluster_join_tokens",
    ] {
        for event in ["insert", "update", "delete"] {
            guards.push(format!("cluster_sharing_freeze_{table}_{event}"));
        }
    }
    let guard_names =
        serde_json::to_string(&guards).map_err(|error| Error::Config(error.to_string().into()))?;
    let mut shape=crate::query::query_consistent_local(&state.raft_db.raft,state.raft_db.log_statements,state.raft_db.read_pool.clone(),
        "SELECT (SELECT COUNT(*) FROM sqlite_master WHERE type='trigger' AND name IN (SELECT value FROM json_each($1)))=15 AND (SELECT COUNT(*) FROM pragma_table_list WHERE name IN ('cluster_sharing_membership_intents','cluster_sharing_join_declarations') AND type='table' AND strict=1)=2 AND (SELECT COUNT(*) FROM pragma_table_info('cluster_sharing_membership_intents'))=7 AND (SELECT COUNT(*) FROM pragma_table_info('cluster_sharing_membership_intents') WHERE (name='raft_id' AND type='INTEGER' AND pk=1) OR (name IN ('node_id','attempt_id','operation','api_address','raft_address') AND type='TEXT' AND pk=0 AND \"notnull\"=1) OR (name='claimed_at' AND type='INTEGER' AND pk=0 AND \"notnull\"=1))=7 AND (SELECT COUNT(*) FROM pragma_table_info('cluster_sharing_join_declarations'))=7 AND (SELECT COUNT(*) FROM pragma_table_info('cluster_sharing_join_declarations') WHERE (name='token_hash' AND type='TEXT' AND pk=1 AND \"notnull\"=1) OR (name='capability' AND type='TEXT' AND pk=2 AND \"notnull\"=1) OR (name IN ('node_id','api_address','raft_address') AND type='TEXT' AND pk=0 AND \"notnull\"=1) OR (name IN ('raft_id','last_seen_at') AND type='INTEGER' AND pk=0 AND \"notnull\"=1))=7 AS valid",membership_params!(guard_names.clone())).await?;
    if shape
        .first_mut()
        .ok_or_else(|| Error::Config("missing sharing admission shape".into()))?
        .try_get::<i64>("valid")?
        != 1
    {
        return Err(Error::Config(
            "partial sharing membership admission schema".into(),
        ));
    }
    let mut existing=crate::query::query_consistent_local(&state.raft_db.raft,state.raft_db.log_statements,state.raft_db.read_pool.clone(),
        "SELECT attempt_id,operation,api_address,raft_address FROM cluster_sharing_membership_intents WHERE raft_id=$1",membership_params!(raft_id)).await?;
    if let Some(intent) = existing.first_mut() {
        if intent.try_get::<String>("operation")? != operation
            || intent.try_get::<String>("api_address")? != node.addr_api
            || intent.try_get::<String>("raft_address")? != node.addr_raft
        {
            return Err(Error::Config(
                "another sharing membership outcome remains unresolved".into(),
            ));
        }
        return Ok(Some(SharingMembershipIntent {
            raft_id,
            attempt_id: intent.try_get("attempt_id")?,
        }));
    }
    let metrics = state.raft_db.raft.metrics().borrow().clone();
    let applied_membership =
        metrics
            .membership_config
            .log_id()
            .as_ref()
            .is_some_and(|membership| {
                metrics
                    .last_applied
                    .as_ref()
                    .is_some_and(|applied| applied.index >= membership.index)
            })
            && metrics
                .membership_config
                .membership()
                .get_joint_config()
                .len()
                == 1;
    let exact_member = applied_membership
        && metrics
            .membership_config
            .membership()
            .get_node(&node.id)
            .is_some_and(|member| {
                member.addr_api == node.addr_api && member.addr_raft == node.addr_raft
            });
    if exact_member
        && (operation == "learner"
            || metrics
                .membership_config
                .voter_ids()
                .any(|id| id == node.id))
    {
        return Ok(None);
    }
    let attempt_id = uuid::Uuid::now_v7().to_string();
    let now = chrono::Utc::now().timestamp_millis();
    let changed=sharing_membership_write(state,
        "INSERT INTO cluster_sharing_membership_intents(raft_id,node_id,attempt_id,operation,api_address,raft_address,claimed_at) SELECT $1,node.node_id,$2,$3,$4,$5,$6 FROM cluster_nodes node WHERE node.raft_id=$1 AND node.removed_at IS NULL AND node.api_address=$4 AND node.raft_address=$5 AND (SELECT COUNT(*) FROM sqlite_master WHERE type='trigger' AND name IN (SELECT value FROM json_each($7)))=15".to_owned(),
        membership_params!(raft_id,attempt_id.clone(),operation,node.addr_api.clone(),node.addr_raft.clone(),now,guard_names)).await?;
    if changed != 1 {
        return Err(Error::Config(
            "installed sharing schema has no complete current admission proof".into(),
        ));
    }
    Ok(Some(SharingMembershipIntent {
        raft_id,
        attempt_id,
    }))
}

/// The metrics once they show at least `read` applied. OpenRaft publishes them
/// at the end of a core turn, but answers proposals and `ensure_linearizable`
/// within one. A snapshot read right after either can predate the entry that
/// was just applied.
#[cfg(feature = "sqlite")]
async fn metrics_applied_to(
    mut metrics: tokio::sync::watch::Receiver<openraft::RaftMetrics<u64, Node>>,
    read: Option<u64>,
) -> Result<openraft::RaftMetrics<u64, Node>, Error> {
    let current = metrics
        .wait_for(|current| {
            current.running_state.is_err()
                || current.last_applied.as_ref().map(|applied| applied.index) >= read
        })
        .await
        .map_err(|_| Error::Error("Raft stopped before publishing its applied index".into()))?
        .clone();
    match &current.running_state {
        Ok(()) => Ok(current),
        Err(error) => Err(Error::Error(error.to_string().into())),
    }
}

#[cfg(feature = "sqlite")]
async fn sharing_membership_finish(
    state: &AppStateExt,
    node: &Node,
    voter: bool,
    intent: Option<SharingMembershipIntent>,
) -> Result<(), Error> {
    let Some(intent) = intent else {
        return Ok(());
    };
    let read = state.raft_db.raft.ensure_linearizable().await?;
    let metrics = metrics_applied_to(
        state.raft_db.raft.metrics(),
        read.map(|log_id| log_id.index),
    )
    .await?;
    let applied_membership =
        metrics
            .membership_config
            .log_id()
            .as_ref()
            .is_some_and(|membership| {
                metrics
                    .last_applied
                    .as_ref()
                    .is_some_and(|applied| applied.index >= membership.index)
            })
            && metrics
                .membership_config
                .membership()
                .get_joint_config()
                .len()
                == 1;
    let committed = applied_membership
        && metrics
            .membership_config
            .membership()
            .get_node(&node.id)
            .is_some_and(|member| {
                member.addr_api == node.addr_api && member.addr_raft == node.addr_raft
            })
        && (!voter
            || metrics
                .membership_config
                .voter_ids()
                .any(|id| id == node.id));
    if !committed {
        return Err(Error::Config(
            "sharing membership outcome remains unresolved".into(),
        ));
    }
    let changed = sharing_membership_write(
        state,
        "DELETE FROM cluster_sharing_membership_intents WHERE raft_id=$1 AND attempt_id=$2"
            .to_owned(),
        membership_params!(intent.raft_id, intent.attempt_id),
    )
    .await?;
    if changed != 1 {
        return Err(Error::Config(
            "sharing membership intent changed before completion".into(),
        ));
    }
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ClusterLeaveReq {
    pub node_id: u64,
    pub stay_as_learner: bool,
}

#[derive(Clone)]
pub(crate) struct SnapshotTransportEndpoint {
    secret_api: Arc<str>,
    status: crate::LocalSnapshotTransportStatus,
}

pub(crate) fn snapshot_transport_sqlite_route<S>(
    secret_api: &str,
    status: crate::LocalSnapshotTransportStatus,
) -> MethodRouter<S>
where
    S: Clone + Send + Sync + 'static,
{
    get(snapshot_transport_sqlite).layer(Extension(SnapshotTransportEndpoint {
        secret_api: Arc::from(secret_api),
        status,
    }))
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum MembershipChangeReq {
    FencedRemoveVoter(FencedVoterReduction),
    RemoveVoter { remove_voter: NodeId },
    SetVoters(BTreeSet<NodeId>),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FencedVoterReduction {
    fenced_remove_voter: crate::ReductionFenceReference,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FencedLearnerReduction {
    fenced_leave: crate::ReductionFenceReference,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum MembershipLeaveReq {
    Fenced(FencedLearnerReduction),
    Legacy(ClusterLeaveReq),
}

#[tracing::instrument(skip_all)]
pub(crate) async fn add_learner(
    state: AppStateExt,
    headers: HeaderMap,
    Path(raft_type): Path<RaftType>,
    body: body::Bytes,
) -> Result<Response, Error> {
    validate_secret(&state, &headers)?;

    let LearnerReq {
        node_id,
        addr_api,
        addr_raft,
    } = get_payload(&headers, body)?;
    let admission = state.membership_admission.as_ref().map(|policy| {
        policy.prepare(crate::membership_admission::MembershipAcquisition::AddLearner { node_id })
    });

    if helpers::is_raft_stopped(&state, &raft_type)
        || !helpers::is_raft_initialized(&state, &raft_type).await?
    {
        return Err(Error::Error("Raft is not initialized".into()));
    }
    are_we_leader(&state, &raft_type).await?;

    let node = Node {
        id: node_id,
        addr_raft,
        addr_api,
    };
    info!("{:?} requests to be added as {:?} Learner", node, raft_type);
    let lock = state.raft_lock.lock().await;
    are_we_leader(&state, &raft_type).await?;
    refuse_reconciling_absent_member(&state, &raft_type, &headers, &node, false).await?;
    #[cfg(feature = "sqlite")]
    let sharing_intent = sharing_membership_claim(&state, &raft_type, &node, "learner").await?;
    let nid = node.id;
    let res =
        helpers::add_new_learner(&state, &raft_type, node.clone(), admission.as_deref()).await;
    match res {
        Ok(_) => {
            let mut metrics = helpers::get_raft_metrics(&state, &raft_type).await;
            let mut is_member = metrics
                .membership_config
                .membership()
                .get_node(&nid)
                .is_some()
                && helpers::membership_is_applied(&metrics);
            while !is_member {
                info!("Waiting for node {nid} to become a committed learner");
                time::sleep(Duration::from_millis(500)).await;
                metrics = helpers::get_raft_metrics(&state, &raft_type).await;
                is_member = metrics
                    .membership_config
                    .membership()
                    .get_node(&nid)
                    .is_some()
                    && helpers::membership_is_applied(&metrics);
            }

            #[cfg(feature = "sqlite")]
            sharing_membership_finish(&state, &node, false, sharing_intent).await?;
            // give it a second to sync before dropping the lock
            time::sleep(Duration::from_millis(1000)).await;
            drop(lock);
            info!("Added node {nid} as commited {:?} learner", raft_type);
            fmt_ok(headers, ())
        }
        Err(err) => {
            error!("Error adding node as {:?} learner: {:?}", raft_type, err);
            Err(err)
        }
    }
}

/// What an unfinished joint configuration does to one node's vote. For a node
/// in both voter sets, or in neither, the change is about another node.
#[derive(Debug, PartialEq)]
enum JointChange {
    Adds,
    Removes,
}

fn joint_change(metrics: &openraft::RaftMetrics<u64, Node>, node_id: u64) -> Option<JointChange> {
    let voter_sets = metrics.membership_config.membership().get_joint_config();
    let [old, .., new] = voter_sets.as_slice() else {
        return None;
    };
    match (old.contains(&node_id), new.contains(&node_id)) {
        (false, true) => Some(JointChange::Adds),
        (true, false) => Some(JointChange::Removes),
        _ => None,
    }
}

/// Changes specified learners to members, or remove members.
#[tracing::instrument(skip_all)]
pub(crate) async fn become_member(
    state: AppStateExt,
    headers: HeaderMap,
    Path(raft_type): Path<RaftType>,
    body: body::Bytes,
) -> Result<Response, Error> {
    validate_secret(&state, &headers)?;
    let payload = get_payload::<LearnerReq>(&headers, body)?;
    let admission = state.membership_admission.as_ref().map(|policy| {
        policy.prepare(
            crate::membership_admission::MembershipAcquisition::Promote {
                node_id: payload.node_id,
            },
        )
    });

    if helpers::is_raft_stopped(&state, &raft_type)
        || !helpers::is_raft_initialized(&state, &raft_type).await?
    {
        return Err(Error::Error("Raft is not initialized".into()));
    }
    are_we_leader(&state, &raft_type).await?;

    let lock = state.raft_lock.lock().await;
    are_we_leader(&state, &raft_type).await?;
    let node = Node {
        id: payload.node_id,
        addr_api: payload.addr_api.clone(),
        addr_raft: payload.addr_raft.clone(),
    };
    refuse_reconciling_absent_member(&state, &raft_type, &headers, &node, true).await?;
    info!("{:?} Node membership request: {:?}", raft_type, payload);

    let mut metrics = helpers::get_raft_metrics(&state, &raft_type).await;
    debug!("{:?} Members before add: {:?}", raft_type, metrics);
    // Before the claim, which would freeze the rows of a node being removed.
    if joint_change(&metrics, payload.node_id) == Some(JointChange::Removes) {
        return Err(Error::LeaderChange(
            "this voter is being removed; its removal must finish first".into(),
        ));
    }

    #[cfg(feature = "sqlite")]
    let sharing_intent = sharing_membership_claim(&state, &raft_type, &node, "voter").await?;
    let is_voter = metrics
        .membership_config
        .voter_ids()
        .any(|id| id == payload.node_id);
    if is_voter {
        // An effective vote may be an already submitted, ambiguous proposal.
        // Reconcile its application; do not acquire another vote.
        while !helpers::membership_is_applied(&metrics) {
            time::sleep(Duration::from_millis(500)).await;
            metrics = helpers::get_raft_metrics(&state, &raft_type).await;
            if !metrics
                .membership_config
                .voter_ids()
                .any(|id| id == payload.node_id)
            {
                return Err(Error::LeaderChange(
                    "pending voter membership changed during reconciliation".into(),
                ));
            }
        }
        // Plurx patch 47: the change that added this vote can have stopped
        // after its joint entry. No leader proposes the uniform one by itself.
        if joint_change(&metrics, payload.node_id) == Some(JointChange::Adds) {
            helpers::finish_promotion(&state, &raft_type, payload.node_id).await?;
        }
        #[cfg(feature = "sqlite")]
        sharing_membership_finish(&state, &node, true, sharing_intent).await?;
        info!(
            "Node {} is a voter already - nothing left to do",
            payload.node_id
        );
        return fmt_ok(headers, ());
    }

    match helpers::add_voter(&state, &raft_type, payload.node_id, admission.as_deref()).await {
        Ok(_) => {
            metrics = helpers::get_raft_metrics(&state, &raft_type).await;
            let mut is_voter = metrics
                .membership_config
                .voter_ids()
                .any(|id| id == payload.node_id);
            while !is_voter {
                info!(
                    "Waiting for node {} to become a committed learner",
                    payload.node_id
                );
                time::sleep(Duration::from_millis(500)).await;
                metrics = helpers::get_raft_metrics(&state, &raft_type).await;
                is_voter = metrics
                    .membership_config
                    .voter_ids()
                    .any(|id| id == payload.node_id);
            }

            #[cfg(feature = "sqlite")]
            sharing_membership_finish(&state, &node, true, sharing_intent).await?;
            // give it a second to sync before dropping the lock
            time::sleep(Duration::from_millis(1000)).await;
            drop(lock);
            info!("Added node {} as {:?} member", payload.node_id, raft_type);
            fmt_ok(headers, ())
        }
        Err(err) => {
            error!("Error adding node as member: {:?}", err);
            Err(err)
        }
    }
}

async fn are_we_leader(state: &AppStateExt, raft_type: &RaftType) -> Result<(), Error> {
    if let Some(leader_id) = helpers::get_raft_leader(state, raft_type).await {
        if leader_id == state.id {
            Ok(())
        } else {
            let metrics = helpers::get_raft_metrics(state, raft_type).await;
            let leader = metrics
                .membership_config
                .membership()
                .get_node(&leader_id)
                .expect("Leader ID to always exist in membership config");

            let err = RaftError::APIError(CheckIsLeaderError::ForwardToLeader(ForwardToLeader {
                leader_id: Some(leader_id),
                leader_node: Some(leader.clone()),
            }));
            Err(Error::CheckIsLeaderError(Box::new(err)))
        }
    } else {
        Err(Error::LeaderChange("Leader election in progress".into()))
    }
}

pub(crate) async fn get_membership(
    state: AppStateExt,
    headers: HeaderMap,
    Path(raft_type): Path<RaftType>,
) -> Result<Response, Error> {
    validate_secret(&state, &headers)?;

    if helpers::is_raft_stopped(&state, &raft_type)
        || !helpers::is_raft_initialized(&state, &raft_type).await?
    {
        return Err(Error::Config("Raft node has not been initialized".into()));
    }

    let metrics = helpers::get_raft_metrics(&state, &raft_type).await;
    let mut members = metrics.membership_config;

    // it is possible to end up in a race condition on rolling releases
    if members.nodes().count() == 0 {
        time::sleep(Duration::from_millis(1000)).await;
        let metrics = helpers::get_raft_metrics(&state, &raft_type).await;
        members = metrics.membership_config;
        debug!("Membership after 1000ms timeout: {:?}", members);

        // if we still have no members, return an error
        return Err(Error::Config(
            "Node is initialized but has no members".into(),
        ));
    }

    fmt_ok(headers, members.membership())
}

/// Changes specified learners to members, or remove members.
pub(crate) async fn post_membership(
    state: AppStateExt,
    headers: HeaderMap,
    Path(raft_type): Path<RaftType>,
    body: body::Bytes,
) -> Result<Response, Error> {
    validate_secret(&state, &headers)?;

    let payload = get_payload::<MembershipChangeReq>(&headers, body)?;
    if let MembershipChangeReq::FencedRemoveVoter(request) = &payload
        && !request.fenced_remove_voter.has_valid_shape()
    {
        return Err(Error::Error("invalid exact reduction reference".into()));
    }
    // Capture this receiver's original installed clock before FIRST await.
    let mut admission = match &payload {
        MembershipChangeReq::FencedRemoveVoter(request) => {
            state.membership_admission.as_ref().map(|policy| {
                policy.prepare(
                    crate::membership_admission::MembershipAcquisition::Reduction {
                        reference: request.fenced_remove_voter.clone(),
                        retain_as_learner: false,
                    },
                )
            })
        }
        _ => None,
    };

    if helpers::is_raft_stopped(&state, &raft_type)
        || !helpers::is_raft_initialized(&state, &raft_type).await?
    {
        return Err(Error::Config("Raft node has not been initialized".into()));
    }

    let _lock = state.raft_lock.lock().await;
    are_we_leader(&state, &raft_type).await?;
    match payload {
        MembershipChangeReq::FencedRemoveVoter(request) => {
            let target = request.fenced_remove_voter.target_raft_id;
            let metrics = helpers::get_raft_metrics(&state, &raft_type).await;
            // Already-applied outcome is reconciliation, not a new grant.
            if metrics
                .membership_config
                .nodes()
                .any(|(id, _)| *id == target)
            {
                let prepared = admission.as_mut().ok_or_else(|| {
                    Error::Error("fenced reduction requires installed node admission".into())
                })?;
                prepared.prepare_proof().await?;
                if metrics.membership_config.voter_ids().any(|id| id == target) {
                    helpers::remove_voter_with_admission(
                        &state,
                        &raft_type,
                        target,
                        false,
                        admission.as_deref(),
                    )
                    .await?;
                } else {
                    helpers::remove_learner_with_admission(
                        &state,
                        &raft_type,
                        target,
                        admission.as_deref(),
                    )
                    .await?;
                }
            }
        }
        // Apply the delta against the membership OpenRaft sees while holding
        // the same lock as learner promotion. Two sequential operations can no
        // longer overwrite one another with client-snapshotted absolute sets.
        MembershipChangeReq::RemoveVoter { remove_voter } => {
            helpers::remove_voter(&state, &raft_type, remove_voter, false).await?;
        }
        // Older clients snapshotted an absolute set before this request reached
        // the leader. Even under the lock, applying it after a learner
        // promotion could eject that new voter. Accept only an already-applied
        // idempotent set; every real removal must use the delta above.
        MembershipChangeReq::SetVoters(voters) => {
            let current = helpers::get_raft_metrics(&state, &raft_type)
                .await
                .membership_config
                .voter_ids()
                .collect::<BTreeSet<_>>();
            if voters != current {
                return Err(Error::Error(
                    "legacy absolute membership changes are refused; retry with the current node-delta protocol"
                        .into(),
                ));
            }
        }
    }

    fmt_ok(headers, ())
}

/// Queue a pre-emptive election on this voter. Authenticated on the private
/// cluster API; callers must separately observe whether the campaign won.
pub(crate) async fn elect(
    state: AppStateExt,
    headers: HeaderMap,
    Path(raft_type): Path<RaftType>,
) -> Result<Response, Error> {
    validate_secret(&state, &headers)?;
    if helpers::is_raft_stopped(&state, &raft_type)
        || !helpers::is_raft_initialized(&state, &raft_type).await?
    {
        return Err(Error::Config("Raft node has not been initialized".into()));
    }
    helpers::trigger_election(&state, &raft_type).await?;
    fmt_ok(headers, ())
}

#[tracing::instrument(skip_all)]
pub async fn leave_cluster(
    state: AppStateExt,
    headers: HeaderMap,
    Path(raft_type): Path<RaftType>,
    body: body::Bytes,
) -> Result<Response, Error> {
    validate_secret(&state, &headers)?;

    let request = get_payload::<MembershipLeaveReq>(&headers, body)?;
    let (payload, reference) = match request {
        MembershipLeaveReq::Fenced(request) => {
            if !request.fenced_leave.has_valid_shape() {
                return Err(Error::Error("invalid exact reduction reference".into()));
            }
            (
                ClusterLeaveReq {
                    node_id: request.fenced_leave.target_raft_id,
                    stay_as_learner: false,
                },
                Some(request.fenced_leave),
            )
        }
        MembershipLeaveReq::Legacy(payload) => (payload, None),
    };
    // Pure capture is before initialized/leader/lock/Store futures.
    let mut admission = reference.and_then(|reference| {
        state.membership_admission.as_ref().map(|policy| {
            policy.prepare(
                crate::membership_admission::MembershipAcquisition::Reduction {
                    reference,
                    retain_as_learner: false,
                },
            )
        })
    });

    if helpers::is_raft_stopped(&state, &raft_type)
        || !helpers::is_raft_initialized(&state, &raft_type).await?
    {
        return Err(Error::Config("Raft node has not been initialized".into()));
    }
    are_we_leader(&state, &raft_type).await?;

    leave_cluster_exec_with_admission(
        &state.0,
        &raft_type,
        payload,
        admission.as_mut().map(|prepared| {
            &mut **prepared as &mut dyn crate::membership_admission::PreparedMembershipAdmission
        }),
    )
    .await?;

    Ok(Response::new(Body::empty()))
}

#[cfg(feature = "cache")]
pub async fn leave_cluster_exec(
    state: &Arc<AppState>,
    raft_type: &RaftType,
    payload: ClusterLeaveReq,
) -> Result<(), Error> {
    leave_cluster_exec_with_admission(state, raft_type, payload, None).await
}

async fn leave_cluster_exec_with_admission(
    state: &Arc<AppState>,
    raft_type: &RaftType,
    payload: ClusterLeaveReq,
    mut admission: Option<&mut (dyn crate::membership_admission::PreparedMembershipAdmission + '_)>,
) -> Result<(), Error> {
    info!("{:?} Node {:?}", raft_type, payload);

    let lock = state.raft_lock.lock().await;

    let mut metrics = helpers::get_raft_metrics(state, raft_type).await;
    let mut is_member = metrics
        .membership_config
        .nodes()
        .any(|(id, _)| *id == payload.node_id);

    if is_member {
        if let Some(prepared) = admission.as_mut() {
            prepared.prepare_proof().await?;
        }
        let prepared = admission.as_ref().map(|prepared| {
            &**prepared as &dyn crate::membership_admission::PreparedMembershipAdmission
        });
        warn!(
            "Node {} ({:?}) is a cluster member - removing it",
            payload.node_id, raft_type
        );
        let mut is_voter = metrics
            .membership_config
            .voter_ids()
            .any(|id| id == payload.node_id);

        if is_voter {
            warn!("Node {} ({:?}) is a Voter", payload.node_id, raft_type);
            if let Err(err) = helpers::remove_voter_with_admission(
                state,
                raft_type,
                payload.node_id,
                payload.stay_as_learner,
                prepared,
            )
            .await
            {
                error!(
                    "Error removing Node {} ({:?}) from Voters: {:?}",
                    payload.node_id, raft_type, err
                );
                return Err(err);
            }
            while is_voter {
                info!(
                    "Waiting until Node {} is not a ({:?}) Voter anymore\nVoter IDs: {:?}\nis_voter: {}",
                    payload.node_id,
                    raft_type,
                    metrics.membership_config.voter_ids().collect::<Vec<_>>(),
                    is_voter
                );
                time::sleep(Duration::from_millis(500)).await;
                metrics = helpers::get_raft_metrics(state, raft_type).await;
                is_voter = metrics
                    .membership_config
                    .voter_ids()
                    .any(|id| id == payload.node_id);
            }
        } else if !payload.stay_as_learner {
            warn!(
                "Node {} ({:?}) is a Learner and should not stay one",
                payload.node_id, raft_type
            );
            if let Err(err) =
                helpers::remove_learner_with_admission(state, raft_type, payload.node_id, prepared)
                    .await
            {
                error!(
                    "Error removing Node {} ({:?}) from Learners: {:?}",
                    payload.node_id, raft_type, err
                );
                return Err(err);
            }
            while is_member {
                info!(
                    "Waiting until Node {} ({:?}) is not a Learner anymore",
                    payload.node_id, raft_type,
                );
                time::sleep(Duration::from_millis(500)).await;
                metrics = helpers::get_raft_metrics(state, raft_type).await;
                is_member = metrics
                    .membership_config
                    .nodes()
                    .any(|(id, _)| *id == payload.node_id);
            }
        }
    }

    drop(lock);
    info!(
        "Node {} ({:?}) has left the cluster: {:?}",
        payload.node_id,
        raft_type,
        metrics.membership_config.membership()
    );

    Ok(())
}

/// Get the latest metrics of the cluster
pub(crate) async fn metrics(
    state: AppStateExt,
    headers: HeaderMap,
    Path(raft_type): Path<RaftType>,
) -> Result<Response, Error> {
    validate_secret(&state, &headers)?;

    let metrics = helpers::get_raft_metrics(&state, &raft_type).await;
    fmt_ok(headers, &metrics)
}

/// Read this process's bounded SQLite snapshot transport observations.
///
/// The adjacent metrics route uses the same API secret. This projection reads
/// only node-owned memory and therefore remains available while the embedding
/// daemon is still waiting to open its public listener.
pub(crate) async fn snapshot_transport_sqlite(
    Extension(endpoint): Extension<SnapshotTransportEndpoint>,
    headers: HeaderMap,
) -> Result<Response, Error> {
    validate_secret_value(&endpoint.secret_api, &headers)?;
    let mut snapshot = endpoint.status.snapshot();
    snapshot
        .observations
        .retain(|observation| observation.raft_group == "sqlite");
    let mut response = Json(snapshot).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    Ok(response)
}

#[cfg(all(test, feature = "sqlite"))]
mod applied_metrics_tests {
    use super::*;
    use openraft::{CommittedLeaderId, LogId, RaftMetrics};

    fn applied(index: u64) -> RaftMetrics<u64, Node> {
        let mut metrics = RaftMetrics::new_initial(1);
        metrics.last_applied = Some(LogId::new(CommittedLeaderId::new(1, 1), index));
        metrics
    }

    #[tokio::test(start_paused = true)]
    async fn a_membership_outcome_waits_for_metrics_that_show_it_applied() {
        let (publish, metrics) = tokio::sync::watch::channel(applied(180));
        let outcome = tokio::spawn(metrics_applied_to(metrics.clone(), Some(181)));
        time::sleep(Duration::from_secs(1)).await;
        assert!(!outcome.is_finished(), "answered from stale metrics");
        publish.send(applied(181)).expect("waiting outcome");
        let current = outcome
            .await
            .expect("outcome task")
            .expect("applied metrics");
        assert_eq!(current.last_applied.expect("applied entry").index, 181);

        // A core that stops never reaches the index; waiting would never end.
        let outcome = tokio::spawn(metrics_applied_to(metrics.clone(), Some(182)));
        let mut stopped = applied(181);
        stopped.running_state = Err(openraft::error::Fatal::Stopped);
        publish.send(stopped).expect("waiting outcome");
        assert!(outcome.await.expect("outcome task").is_err());
        publish.send(applied(181)).expect("waiting outcome");
        let outcome = tokio::spawn(metrics_applied_to(metrics, Some(182)));
        drop(publish);
        assert!(outcome.await.expect("outcome task").is_err());
    }
}

/// OpenRaft commits a joint configuration and then a uniform one from the same
/// caller's future. Dropping that caller in between leaves the cluster joint.
#[cfg(all(test, feature = "sqlite"))]
mod interrupted_promotion_tests {
    use super::*;
    use crate::membership_admission::{
        MembershipAcquisition, MembershipAdmission, PreparedMembershipAdmission,
    };
    use crate::start::{StartupPhase, start_node_inner};
    use crate::{Client, NodeConfig, NodeListeners};
    use openraft::ChangeMembers;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const SECRET: &str = "interrupted-promotion-secret";

    /// Counts what the leader spends, which is one redemption per proposal
    /// that grants a node something new.
    #[derive(Default)]
    struct CountedAdmission(AtomicUsize);

    struct Prepared<'a>(&'a AtomicUsize);

    impl PreparedMembershipAdmission for Prepared<'_> {
        fn redeem(&self) -> Result<(), Error> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    impl MembershipAdmission for CountedAdmission {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn prepare(&self, _: MembershipAcquisition) -> Box<dyn PreparedMembershipAdmission + '_> {
            Box::new(Prepared(&self.0))
        }
        fn bind_membership(&self, _: crate::LocalDbRaftMetrics) -> Result<(), Error> {
            Ok(())
        }
    }

    /// The least schema `sharing_membership_claim` accepts as installed.
    async fn install_sharing_schema(client: &Client, nodes: &[Node]) {
        let mut schema = vec![
            "CREATE TABLE cluster_nodes(node_id TEXT PRIMARY KEY, raft_id INTEGER, removed_at INTEGER, api_address TEXT, raft_address TEXT)".to_owned(),
            "CREATE TABLE cluster_node_capabilities(node_id TEXT)".to_owned(),
            "CREATE TABLE cluster_join_tokens(node_id TEXT)".to_owned(),
            "CREATE TABLE cluster_sharing_membership_intents(raft_id INTEGER PRIMARY KEY, node_id TEXT NOT NULL, attempt_id TEXT NOT NULL, operation TEXT NOT NULL, api_address TEXT NOT NULL, raft_address TEXT NOT NULL, claimed_at INTEGER NOT NULL) STRICT".to_owned(),
            "CREATE TABLE cluster_sharing_join_declarations(token_hash TEXT NOT NULL, capability TEXT NOT NULL, node_id TEXT NOT NULL, api_address TEXT NOT NULL, raft_address TEXT NOT NULL, raft_id INTEGER NOT NULL, last_seen_at INTEGER NOT NULL, PRIMARY KEY(token_hash, capability)) STRICT".to_owned(),
        ];
        let intents = "cluster_sharing_membership_intents";
        let mut guards = vec![
            (
                "cluster_sharing_principal_membership_claim_guard".to_owned(),
                "INSERT",
                intents,
            ),
            (
                "cluster_sharing_catalogue_membership_claim_guard".to_owned(),
                "INSERT",
                intents,
            ),
            (
                "cluster_sharing_membership_intent_update_guard".to_owned(),
                "UPDATE",
                intents,
            ),
        ];
        for table in [
            "cluster_nodes",
            "cluster_node_capabilities",
            "cluster_sharing_join_declarations",
            "cluster_join_tokens",
        ] {
            for event in ["INSERT", "UPDATE", "DELETE"] {
                let name = format!(
                    "cluster_sharing_freeze_{table}_{}",
                    event.to_ascii_lowercase()
                );
                guards.push((name, event, table));
            }
        }
        schema.extend(guards.iter().map(|(name, event, table)| {
            format!("CREATE TRIGGER {name} BEFORE {event} ON {table} WHEN 0 BEGIN SELECT 1; END")
        }));
        for sql in schema {
            client.execute(sql, vec![]).await.expect("sharing schema");
        }
        for node in nodes {
            client
                .execute(
                    "INSERT INTO cluster_nodes VALUES ('node-' || $1, $1, NULL, $2, $3)",
                    membership_params!(
                        node.id as i64,
                        node.addr_api.clone(),
                        node.addr_raft.clone()
                    ),
                )
                .await
                .expect("node row");
        }
    }

    async fn intents(client: &Client) -> i64 {
        client
            .query_raw_one(
                "SELECT COUNT(*) AS intents FROM cluster_sharing_membership_intents",
                vec![],
            )
            .await
            .expect("sharing membership intents")
            .get("intents")
    }

    fn voter_sets(client: &Client) -> Vec<BTreeSet<u64>> {
        let state = client.inner.state.as_ref().expect("local node");
        let metrics = state.raft_db.raft.metrics().borrow().clone();
        metrics
            .membership_config
            .membership()
            .get_joint_config()
            .clone()
    }

    fn members(client: &Client) -> BTreeSet<u64> {
        let state = client.inner.state.as_ref().expect("local node");
        let metrics = state.raft_db.raft.metrics().borrow().clone();
        metrics
            .membership_config
            .nodes()
            .map(|(id, _)| *id)
            .collect()
    }

    async fn applied_voter_sets(client: &Client, expected: &[BTreeSet<u64>]) {
        let state = client.inner.state.as_ref().expect("local node");
        state
            .raft_db
            .raft
            .wait(Some(Duration::from_secs(20)))
            .metrics(
                |metrics| {
                    metrics
                        .membership_config
                        .membership()
                        .get_joint_config()
                        .as_slice()
                        == expected
                        && helpers::membership_is_applied(metrics)
                },
                "expected voter sets are applied",
            )
            .await
            .expect("expected voter sets are applied");
    }

    /// Run a membership change exactly as far as its joint entry, then drop
    /// it. The caller proposes the uniform entry only when it is polled again.
    /// The test runtime has one thread, so the core cannot answer within the
    /// first poll and nothing here depends on timing.
    async fn commit_joint_only(
        client: &Client,
        change: ChangeMembers<u64, Node>,
        joint: &[BTreeSet<u64>],
    ) {
        let state = client.inner.state.as_ref().expect("local node");
        let permit = state
            .raft_db
            .proposals
            .try_membership_permit()
            .expect("membership permit");
        let mut interrupted = Box::pin(state.raft_db.change_membership(change, true, permit));
        let pending = std::future::poll_fn(|cx| {
            std::task::Poll::Ready(interrupted.as_mut().poll(cx).is_pending())
        })
        .await;
        assert!(pending, "the joint entry needs a quorum");
        applied_voter_sets(client, joint).await;
    }

    /// What a restarted member sends: finish my membership, never add it.
    async fn reconcile_vote(client: &Client, node: &Node) -> Result<Response, Error> {
        request_vote(client, node, true).await
    }

    async fn request_vote(
        client: &Client,
        node: &Node,
        reconcile: bool,
    ) -> Result<Response, Error> {
        let mut headers = HeaderMap::new();
        headers.insert(
            crate::network::HEADER_NAME_SECRET,
            HeaderValue::from_static(SECRET),
        );
        if reconcile {
            headers.insert(
                HEADER_NAME_RECONCILE_MEMBERSHIP,
                HeaderValue::from_static("1"),
            );
        }
        let body = crate::network::serialize_network(&LearnerReq {
            node_id: node.id,
            addr_api: node.addr_api.clone(),
            addr_raft: node.addr_raft.clone(),
        });
        let state = client.inner.state.clone().expect("local node");
        time::timeout(
            Duration::from_secs(30),
            become_member(
                axum::extract::State(state),
                headers,
                Path(RaftType::Sqlite),
                body.into(),
            ),
        )
        .await
        .expect("the vote request answers")
    }

    /// Node 1 leads as the only voter; every other node joins as a learner.
    struct Cluster {
        root: std::path::PathBuf,
        nodes: Vec<Node>,
        admission: Arc<CountedAdmission>,
        clients: Vec<Client>,
    }

    impl Drop for Cluster {
        fn drop(&mut self) {
            self.clients.clear();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    async fn one_voter_and_learners(learners: usize) -> Cluster {
        let root = std::env::temp_dir().join(format!("hiqlite-joint-{}", uuid::Uuid::now_v7()));
        let sockets = (0..=learners)
            .map(|_| {
                let bind = || {
                    let listener =
                        std::net::TcpListener::bind("127.0.0.1:0").expect("loopback port");
                    listener.set_nonblocking(true).expect("nonblocking");
                    listener
                };
                NodeListeners {
                    raft: bind(),
                    api: bind(),
                }
            })
            .collect::<Vec<_>>();
        let nodes = sockets
            .iter()
            .zip(1..)
            .map(|(sockets, id)| Node {
                id,
                addr_raft: sockets.raft.local_addr().unwrap().to_string(),
                addr_api: sockets.api.local_addr().unwrap().to_string(),
            })
            .collect::<Vec<_>>();
        let admission = Arc::new(CountedAdmission::default());
        let starts = sockets
            .into_iter()
            .zip(1..)
            .map(|(listeners, node_id)| {
                let config = NodeConfig {
                    node_id,
                    nodes: nodes.clone(),
                    data_dir: root.join(node_id.to_string()).display().to_string().into(),
                    listen_addr_api: "127.0.0.1".into(),
                    listen_addr_raft: "127.0.0.1".into(),
                    secret_raft: SECRET.into(),
                    secret_api: SECRET.into(),
                    listeners: Some(listeners),
                    learner_only: node_id != 1,
                    ..Default::default()
                };
                let policy: Arc<dyn MembershipAdmission> = admission.clone();
                tokio::spawn(start_node_inner::<crate::empty::Empty>(
                    Box::new(config),
                    Some(policy),
                    StartupPhase::Normal,
                ))
            })
            .collect::<Vec<_>>();
        let mut clients = Vec::new();
        for start in starts {
            clients.push(start.await.unwrap().expect("node starts"));
        }
        for client in &clients {
            client.wait_until_healthy_db().await;
        }
        applied_voter_sets(&clients[0], &[BTreeSet::from([1])]).await;
        install_sharing_schema(&clients[0], &nodes).await;
        Cluster {
            root,
            nodes,
            admission,
            clients,
        }
    }

    #[tokio::test]
    async fn a_retry_finishes_a_promotion_that_stopped_between_its_two_entries() {
        let cluster = one_voter_and_learners(1).await;
        let (leader, nodes) = (&cluster.clients[0], &cluster.nodes);
        let (joining, admission) = (&nodes[1], &cluster.admission);
        let (old, new) = (BTreeSet::from([1]), BTreeSet::from([1, 2]));

        commit_joint_only(
            leader,
            ChangeMembers::AddVoterIds(BTreeSet::from([2])),
            &[old.clone(), new.clone()],
        )
        .await;
        // Neither the leader nor anything else finishes it by itself.
        time::sleep(Duration::from_secs(2)).await;
        assert_eq!(voter_sets(leader), [old.clone(), new.clone()]);

        let redeemed = admission.0.load(Ordering::SeqCst);
        reconcile_vote(leader, joining)
            .await
            .expect("the retry finishes the interrupted promotion");
        applied_voter_sets(leader, std::slice::from_ref(&new)).await;
        assert_eq!(
            admission.0.load(Ordering::SeqCst),
            redeemed,
            "finishing grants no new vote, so it spends no admission"
        );
        assert_eq!(intents(leader).await, 0, "the outcome released its intent");

        // The same half-way state on the way out is not a vote to finish.
        commit_joint_only(
            leader,
            ChangeMembers::RemoveVoters(BTreeSet::from([2])),
            &[new.clone(), old.clone()],
        )
        .await;
        reconcile_vote(leader, joining)
            .await
            .expect_err("a removal in progress is not turned back into a vote");
        assert_eq!(intents(leader).await, 0, "a refusal freezes no rows");
        // Nor does a voter that stays finish the removal of another one.
        reconcile_vote(leader, &nodes[0])
            .await
            .expect_err("the removal is not this voter's change");
        assert_eq!(voter_sets(leader), [new, old]);
        assert_eq!(admission.0.load(Ordering::SeqCst), redeemed);
    }

    /// Plurx's removal fence and promotion row each name their own node, so a
    /// removal that stopped half way does not hold off another node's vote.
    #[tokio::test]
    async fn a_promotion_does_not_return_the_vote_an_interrupted_removal_took() {
        let cluster = one_voter_and_learners(3).await;
        let (leader, nodes) = (&cluster.clients[0], &cluster.nodes);
        let voters = |ids: &[u64]| ids.iter().copied().collect::<BTreeSet<_>>();
        for node in &nodes[1..3] {
            request_vote(leader, node, false)
                .await
                .expect("nodes 2 and 3 become voters");
        }
        applied_voter_sets(leader, &[voters(&[1, 2, 3])]).await;
        commit_joint_only(
            leader,
            ChangeMembers::RemoveVoters(voters(&[2])),
            &[voters(&[1, 2, 3]), voters(&[1, 3])],
        )
        .await;

        let redeemed = cluster.admission.0.load(Ordering::SeqCst);
        request_vote(leader, &nodes[3], false)
            .await
            .expect("node 4 becomes a voter");
        assert_eq!(voter_sets(leader), [voters(&[1, 3, 4])]);
        // A learner left behind would look removed to Plurx, whose tombstone
        // stands, and would keep replicating for good.
        assert_eq!(members(leader), voters(&[1, 3, 4]));
        assert_eq!(
            cluster.admission.0.load(Ordering::SeqCst),
            redeemed + 1,
            "one vote is granted, so one admission is spent"
        );
        assert_eq!(intents(leader).await, 0, "the outcome released its intent");
    }
}

#[cfg(test)]
mod transport_route_tests {
    use super::*;
    use axum::Router;
    use reqwest::StatusCode;

    #[tokio::test]
    async fn production_transport_route_enforces_auth_and_returns_memory_only_json() {
        let status = crate::LocalSnapshotTransportStatus::new(7, BTreeSet::from([8]));
        let app = Router::new().route(
            "/cluster/transport/sqlite",
            snapshot_transport_sqlite_route("route-secret", status),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind production route test");
        let address = listener.local_addr().expect("route test address");
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve route test");
        });
        let url = format!("http://{address}/cluster/transport/sqlite");
        // `reqwest` here is `rustls-no-provider`; name the provider before
        // building a client. See `http_client::ensure_rustls_crypto_provider`.
        crate::http_client::ensure_rustls_crypto_provider();
        let client = reqwest::Client::new();

        assert_eq!(
            client
                .get(&url)
                .send()
                .await
                .expect("missing secret")
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .get(&url)
                .header(crate::network::HEADER_NAME_SECRET, "wrong")
                .send()
                .await
                .expect("wrong secret")
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let response = client
            .get(&url)
            .header(crate::network::HEADER_NAME_SECRET, "route-secret")
            .send()
            .await
            .expect("valid secret");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(reqwest::header::CACHE_CONTROL),
            Some(&reqwest::header::HeaderValue::from_static(
                "private, no-store"
            ))
        );
        let snapshot = response
            .json::<crate::SnapshotTransportStatus>()
            .await
            .expect("memory-only status JSON");
        assert_eq!(snapshot.observing_node_id, 7);
        assert!(snapshot.observations.is_empty());

        server.abort();
        let _ = server.await;
    }
}
