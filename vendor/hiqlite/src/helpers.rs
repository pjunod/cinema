use crate::app_state::{AppState, RaftType};
use crate::{Error, Node};
use bincode::error::{DecodeError, EncodeError};
use openraft::{ChangeMembers, RaftMetrics};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tracing::info;

#[inline(always)]
pub fn serialize<T: Serialize>(value: &T) -> Result<Vec<u8>, EncodeError> {
    // We are using the legacy config on purpose here. It uses fixed-width integer fields, which
    // uses a bit more space, but is faster.
    bincode::serde::encode_to_vec(value, bincode::config::legacy())
}

#[inline(always)]
pub fn deserialize<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, DecodeError> {
    bincode::serde::decode_from_slice::<T, _>(bytes, bincode::config::legacy()).map(|(res, _)| res)
}

pub async fn is_raft_initialized(
    state: &Arc<AppState>,
    raft_type: &RaftType,
) -> Result<bool, Error> {
    let is_initialized = match raft_type {
        #[cfg(feature = "sqlite")]
        RaftType::Sqlite => state.raft_db.raft.is_initialized().await?,
        #[cfg(feature = "cache")]
        RaftType::Cache => state.raft_cache.raft.is_initialized().await?,
        RaftType::Unknown => panic!("neither `sqlite` nor `cache` feature enabled"),
    };
    Ok(is_initialized)
}

#[inline]
pub fn is_raft_stopped(state: &Arc<AppState>, raft_type: &RaftType) -> bool {
    match raft_type {
        #[cfg(feature = "sqlite")]
        RaftType::Sqlite => state.raft_db.is_raft_stopped.load(Ordering::Relaxed),
        #[cfg(feature = "cache")]
        RaftType::Cache => state.raft_cache.is_raft_stopped.load(Ordering::Relaxed),
        RaftType::Unknown => true,
    }
}

#[inline]
pub async fn get_raft_leader(state: &Arc<AppState>, raft_type: &RaftType) -> Option<u64> {
    match raft_type {
        #[cfg(feature = "sqlite")]
        RaftType::Sqlite => state.raft_db.raft.current_leader().await,
        #[cfg(feature = "cache")]
        RaftType::Cache => state.raft_cache.raft.current_leader().await,
        RaftType::Unknown => panic!("neither `sqlite` nor `cache` feature enabled"),
    }
}

pub async fn get_raft_metrics(
    state: &Arc<AppState>,
    raft_type: &RaftType,
) -> RaftMetrics<u64, Node> {
    match raft_type {
        #[cfg(feature = "sqlite")]
        RaftType::Sqlite => state.raft_db.raft.metrics().borrow().clone(),
        #[cfg(feature = "cache")]
        RaftType::Cache => state.raft_cache.raft.metrics().borrow().clone(),
        RaftType::Unknown => panic!("neither `sqlite` nor `cache` feature enabled"),
    }
}

pub async fn add_new_learner(
    state: &Arc<AppState>,
    raft_type: &RaftType,
    node: Node,
    admission: Option<&dyn crate::membership_admission::PreparedMembershipAdmission>,
) -> Result<(), Error> {
    info!("Adding Node as new {:?} Learner: {:?}", raft_type, node);
    match raft_type {
        #[cfg(feature = "sqlite")]
        RaftType::Sqlite => {
            let metrics = state.raft_db.raft.metrics().borrow().clone();
            if metrics.membership_config.membership().get_node(&node.id) == Some(&node) {
                return Ok(());
            }
            let membership = state.raft_db.proposals.try_membership_permit()?;
            redeem_membership_acquisition(state, admission)?;
            state
                .raft_db
                .add_learner(node.id, node, true, membership)
                .await?;
            Ok(())
        }
        #[cfg(feature = "cache")]
        RaftType::Cache => {
            let metrics = state.raft_cache.raft.metrics().borrow().clone();
            if metrics.membership_config.membership().get_node(&node.id) == Some(&node) {
                return Ok(());
            }
            redeem_membership_acquisition(state, admission)?;
            state
                .raft_cache
                .raft
                .add_learner(node.id, node, true)
                .await?;
            Ok(())
        }
        RaftType::Unknown => panic!("neither `sqlite` nor `cache` feature enabled"),
    }
}

/// Plurx patch 48: give one node a vote. Call it under `raft_lock`.
///
/// It proposes only the added node. OpenRaft applies that to the last voter set
/// of the membership it holds when it takes the proposal. An absolute set built
/// from `voter_ids()` is the union over a joint configuration, so it also gave
/// back the vote of a node whose removal had stopped at its joint entry.
///
/// Adding a voter removes nobody itself. `retain` is false for the node such a
/// removal was taking out: it leaves the membership here instead of staying
/// behind as a learner. Every removal Plurx sends asks for that; a joint
/// configuration does not record whether its removal wanted to keep a learner.
pub(crate) async fn add_voter(
    state: &Arc<AppState>,
    raft_type: &RaftType,
    node_id: u64,
    admission: Option<&dyn crate::membership_admission::PreparedMembershipAdmission>,
) -> Result<(), Error> {
    info!("Adding Node {node_id} to the {raft_type:?} Raft voters");
    let add = ChangeMembers::AddVoterIds(BTreeSet::from([node_id]));
    match raft_type {
        #[cfg(feature = "sqlite")]
        RaftType::Sqlite => {
            let membership = state.raft_db.proposals.try_membership_permit()?;
            redeem_membership_acquisition(state, admission)?;
            state
                .raft_db
                .change_membership(add, false, membership)
                .await?;
            Ok(())
        }
        #[cfg(feature = "cache")]
        RaftType::Cache => {
            redeem_membership_acquisition(state, admission)?;
            state.raft_cache.raft.change_membership(add, false).await?;
            Ok(())
        }
        RaftType::Unknown => panic!("neither `sqlite` nor `cache` feature enabled"),
    }
}

/// Plurx patch 47: propose the uniform half of a promotion whose joint half is
/// already applied. Call it under `raft_lock`.
///
/// It redeems no admission. The joint entry spent the one this vote needed, and
/// removing nobody makes OpenRaft keep its own last voter set, so this cannot
/// add a voter even if another leader changed the membership in the meantime.
pub(crate) async fn finish_promotion(
    state: &Arc<AppState>,
    raft_type: &RaftType,
    node_id: u64,
) -> Result<(), Error> {
    info!("Finishing the interrupted {raft_type:?} promotion of Node {node_id}");
    let keep_last_voters = ChangeMembers::RemoveVoters(BTreeSet::new());
    let membership = match raft_type {
        #[cfg(feature = "sqlite")]
        RaftType::Sqlite => {
            let permit = state.raft_db.proposals.try_membership_permit()?;
            state
                .raft_db
                .change_membership(keep_last_voters, true, permit)
                .await?
                .membership
        }
        #[cfg(feature = "cache")]
        RaftType::Cache => {
            state
                .raft_cache
                .raft
                .change_membership(keep_last_voters, true)
                .await?
                .membership
        }
        RaftType::Unknown => panic!("neither `sqlite` nor `cache` feature enabled"),
    };
    if membership.is_some_and(|membership| membership.voter_ids().any(|id| id == node_id)) {
        Ok(())
    } else {
        Err(Error::LeaderChange(
            "the interrupted promotion was undone by another leader".into(),
        ))
    }
}

pub(crate) fn membership_is_applied(metrics: &RaftMetrics<u64, Node>) -> bool {
    metrics.running_state.is_ok()
        && metrics
            .membership_config
            .log_id()
            .as_ref()
            .zip(metrics.last_applied.as_ref())
            .is_some_and(|(entry, applied)| entry.index < applied.index || entry == applied)
}

fn redeem_membership_acquisition(
    state: &AppState,
    prepared: Option<&dyn crate::membership_admission::PreparedMembershipAdmission>,
) -> Result<(), Error> {
    match (state.membership_admission.as_ref(), prepared) {
        (Some(_), Some(prepared)) => prepared.redeem(),
        (Some(_), None) => Err(Error::Error(
            "membership acquisition has no original admission".into(),
        )),
        (None, _) => Ok(()),
    }
}

/// Ask this voter to queue an election immediately.
///
/// OpenRaft 0.9 has no dedicated leader-transfer API. A successful call means
/// only that this voter accepted the command; the campaign can still lose to
/// an active leader lease, so callers must independently observe its outcome.
pub async fn trigger_election(state: &Arc<AppState>, raft_type: &RaftType) -> Result<(), Error> {
    match raft_type {
        #[cfg(feature = "sqlite")]
        RaftType::Sqlite => {
            // Plurx patch 44: refusing sends the caller to its next candidate.
            if let Some(held) = *state.raft_db.storage_drain.held().borrow() {
                return Err(Error::Error(
                    format!(
                        "this node cannot lead: its storage refuses entry {}",
                        held.index
                    )
                    .into(),
                ));
            }
            state.raft_db.raft.trigger().elect().await?
        }
        #[cfg(feature = "cache")]
        RaftType::Cache => state.raft_cache.raft.trigger().elect().await?,
        RaftType::Unknown => panic!("neither `sqlite` nor `cache` feature enabled"),
    }
    Ok(())
}

#[cfg(feature = "cache")]
pub async fn remove_learner(
    state: &Arc<AppState>,
    raft_type: &RaftType,
    node_id: u64,
) -> Result<(), Error> {
    remove_learner_with_admission(state, raft_type, node_id, None).await
}

pub(crate) async fn remove_learner_with_admission(
    state: &Arc<AppState>,
    raft_type: &RaftType,
    node_id: u64,
    admission: Option<&dyn crate::membership_admission::PreparedMembershipAdmission>,
) -> Result<(), Error> {
    info!("Removing Node {} from {:?} Learners", node_id, raft_type);
    let mut set = BTreeSet::new();
    set.insert(node_id);

    match raft_type {
        #[cfg(feature = "sqlite")]
        RaftType::Sqlite => {
            let membership = state.raft_db.proposals.try_membership_permit()?;
            redeem_membership_acquisition(state, admission)?;
            state
                .raft_db
                .change_membership(ChangeMembers::RemoveNodes(set), false, membership)
                .await?;
            Ok(())
        }
        #[cfg(feature = "cache")]
        RaftType::Cache => {
            redeem_membership_acquisition(state, admission)?;
            state
                .raft_cache
                .raft
                .change_membership(ChangeMembers::RemoveNodes(set), false)
                .await?;
            Ok(())
        }
        RaftType::Unknown => panic!("neither `sqlite` nor `cache` feature enabled"),
    }
}

// pub async fn remove_voter(
//     state: &Arc<AppState>,
//     raft_type: &RaftType,
//     new_members: BTreeMap<NodeId, Node>,
//     // node_id: u64,
//     retain: bool,
// ) -> Result<(), Error> {
//     info!(
//         "Removing Node from {:?} Voters, new members: {:?}",
//         raft_type, new_members
//     );
//     // info!("Removing Node {} from {:?} Voters", node_id, raft_type);
//     // let mut set = BTreeSet::new();
//     // set.insert(node_id);
//
//     match raft_type {
//         #[cfg(feature = "sqlite")]
//         RaftType::Sqlite => {
//             state
//                 .raft_db
//                 .raft
//                 .change_membership(ChangeMembers::SetNodes(new_members), retain)
//                 .await?;
//             Ok(())
//         }
//         #[cfg(feature = "cache")]
//         RaftType::Cache => {
//             state
//                 .raft_cache
//                 .raft
//                 // .change_membership(ChangeMembers::RemoveVoters(set), retain)
//                 .change_membership(ChangeMembers::SetNodes(new_members), retain)
//                 .await?;
//             Ok(())
//         }
//         RaftType::Unknown => panic!("neither `sqlite` nor `cache` feature enabled"),
//     }
// }

pub async fn remove_voter(
    state: &Arc<AppState>,
    raft_type: &RaftType,
    // new_members: BTreeMap<NodeId, Node>,
    node_id: u64,
    retain: bool,
) -> Result<(), Error> {
    remove_voter_with_admission(state, raft_type, node_id, retain, None).await
}

pub(crate) async fn remove_voter_with_admission(
    state: &Arc<AppState>,
    raft_type: &RaftType,
    node_id: u64,
    retain: bool,
    admission: Option<&dyn crate::membership_admission::PreparedMembershipAdmission>,
) -> Result<(), Error> {
    // info!(
    //     "Removing Node from {:?} Voters, new members: {:?}",
    //     raft_type, new_members
    // );
    info!("Removing Node {} from {:?} Voters", node_id, raft_type);
    let mut set = BTreeSet::new();
    set.insert(node_id);

    match raft_type {
        #[cfg(feature = "sqlite")]
        RaftType::Sqlite => {
            let membership = state.raft_db.proposals.try_membership_permit()?;
            redeem_membership_acquisition(state, admission)?;
            state
                .raft_db
                .change_membership(ChangeMembers::RemoveVoters(set), retain, membership)
                // .change_membership(ChangeMembers::SetNodes(new_members), retain)
                .await?;
            Ok(())
        }
        #[cfg(feature = "cache")]
        RaftType::Cache => {
            redeem_membership_acquisition(state, admission)?;
            state
                .raft_cache
                .raft
                .change_membership(ChangeMembers::RemoveVoters(set), retain)
                // .change_membership(ChangeMembers::SetNodes(new_members), retain)
                .await?;
            Ok(())
        }
        RaftType::Unknown => panic!("neither `sqlite` nor `cache` feature enabled"),
    }
}

/// Restricts the access for the given path.
#[inline]
pub async fn set_path_access(path: &str, mode: u32) -> Result<(), Error> {
    #[cfg(target_family = "unix")]
    {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&path, Permissions::from_mode(mode)).await?;
    }
    #[cfg(not(target_family = "unix"))]
    let _ = (path, mode); // The enclosing data-directory DACL is authoritative on Windows.
    Ok(())
}

/// Reads a single line from stdin and returns it `trim`ed.
#[cfg(feature = "server")]
pub async fn read_line_stdin() -> Result<String, Error> {
    let line = tokio::task::spawn_blocking(|| {
        let mut buf = String::with_capacity(4);
        std::io::stdin().read_line(&mut buf)?;
        Ok::<String, Error>(buf.trim().to_string())
    })
    .await??;
    Ok(line)
}
