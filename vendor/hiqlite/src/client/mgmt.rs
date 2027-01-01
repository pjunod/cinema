use crate::app_state::AppState;
use crate::client::stream::ClientStreamReq;
use crate::helpers::deserialize;
use crate::network::HEADER_NAME_SECRET;
use crate::{Client, Error};
use openraft::ServerState;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time;
use tracing::{debug, info};

// Multi-node shutdown deliberately waits 9.5 seconds for readiness propagation
// and may then wait another five seconds for a leader. Keep enough time after
// those waits for Raft, WAL, SQL, and client-stream teardown on a loaded host.
pub(crate) const RAFT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);

#[cfg(feature = "sqlite")]
const SNAPSHOT_TRANSPORT_STATUS_MAX_RESPONSE_BYTES: usize = 256 * 1024;

#[cfg(feature = "sqlite")]
pub(crate) const DB_QUORUM_WATERMARK_MARKER: &str =
    "/* hiqlite-internal:db-quorum-watermark:v1 */ THIS IS NOT SQL";

#[cfg(feature = "sqlite")]
pub(crate) const DB_QUORUM_WATERMARK_COMPAT_PROBE: &str =
    "SELECT 1 AS hiqlite_watermark_stream_compat_v1";

#[cfg(feature = "cache")]
use crate::network::management::{self, ClusterLeaveReq};
#[cfg(feature = "sqlite")]
use crate::store::state_machine::sqlite::state_machine::QueryWrite;
#[cfg(feature = "sqlite")]
use crate::store::state_machine::sqlite::writer::WriterRequest;
#[cfg(any(feature = "sqlite", feature = "cache"))]
use crate::{Node, NodeId};
#[cfg(any(feature = "sqlite", feature = "cache"))]
use openraft::RaftMetrics;
#[cfg(any(feature = "sqlite", feature = "cache"))]
use std::clone::Clone;
#[cfg(any(feature = "sqlite", feature = "cache"))]
use std::sync::atomic::Ordering;

/// Privacy-safe, local-only projection of the database Raft watch channel.
///
/// The projection deliberately omits node addresses and exposes no method
/// that can issue an HTTP request. Consumers can therefore sample local Raft
/// progress without accidentally falling back to the management API.
#[cfg(feature = "sqlite")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalDbRaftSnapshot {
    pub running: bool,
    pub node_id: u64,
    pub current_term: u64,
    pub current_leader: Option<u64>,
    pub last_applied_term: Option<u64>,
    pub last_applied_index: Option<u64>,
}

/// Address-free membership identity from one local Raft watch borrow.
/// Effective membership can precede application: `committed` is false until
/// the corresponding log entry is covered by this node's applied watermark.
/// A changed log identity matters even when member IDs are unchanged (ABA).
#[cfg(feature = "sqlite")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalDbMembershipSnapshot {
    pub running: bool,
    pub node_id: NodeId,
    /// Membership entry (leader term, leader node ID, log index).
    pub membership_log: Option<(u64, NodeId, u64)>,
    pub members: std::collections::BTreeSet<NodeId>,
    pub voters: std::collections::BTreeSet<NodeId>,
    pub committed: bool,
}

/// A leader-issued database commit watermark backed by a quorum heartbeat.
///
/// The term and leader identity describe the leadership proof, not the term
/// that originally appended the committed entry. Callers must bind this tuple
/// to a fresh local Raft observation before using it for a bounded read.
///
/// The protocol scalar advertises that the watermark source implements the
/// same local-read contract as the receiver. A newer receiver therefore fails
/// closed while an older leader is active during a rolling upgrade.
#[cfg(feature = "sqlite")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DbQuorumWatermark {
    pub term: u64,
    pub leader_id: u64,
    pub committed_index: u64,
    pub local_read_protocol_version: u64,
}

/// First protocol that binds one local database query to a quorum watermark.
#[cfg(feature = "sqlite")]
pub const DB_LOCAL_READ_PROTOCOL_VERSION: u64 = 1;

/// Receiver for the in-process database Raft metrics watch channel.
///
/// This type can only be constructed for a [`Client`] backed by a local
/// Hiqlite node. A remote client returns an error instead of silently turning
/// a passive observation into network traffic.
#[cfg(feature = "sqlite")]
#[derive(Clone)]
pub struct LocalDbRaftMetrics {
    receiver: watch::Receiver<RaftMetrics<NodeId, Node>>,
}

#[cfg(feature = "sqlite")]
impl LocalDbRaftMetrics {
    pub(crate) fn from_receiver(receiver: watch::Receiver<RaftMetrics<NodeId, Node>>) -> Self {
        Self { receiver }
    }
    /// Observe the exact local membership without SQL, management IO or awaits.
    /// Initial/closed/unapplied observations cannot establish a committed
    /// empty-remote roster merely because an old peer directory is empty.
    #[must_use]
    pub fn membership_snapshot(&self) -> LocalDbMembershipSnapshot {
        let metrics = self.receiver.borrow();
        let membership = &metrics.membership_config;
        let log = membership.log_id().as_ref();
        let running = metrics.running_state.is_ok() && self.receiver.has_changed().is_ok();
        let committed = running
            && log
                .zip(metrics.last_applied.as_ref())
                .is_some_and(|(entry, applied)| entry.index < applied.index || entry == applied);
        LocalDbMembershipSnapshot {
            running,
            node_id: metrics.id,
            membership_log: log
                .map(|entry| (entry.leader_id.term, entry.leader_id.node_id, entry.index)),
            members: membership.nodes().map(|(id, _)| *id).collect(),
            voters: membership.voter_ids().collect(),
            committed,
        }
    }

    /// Current applied membership entry for a local voter in a multi-voter
    /// deployment. This identity can be rechecked without copying the roster.
    #[must_use]
    pub fn multi_voter_membership_log(&self) -> Option<(u64, NodeId, u64)> {
        let metrics = self.receiver.borrow();
        let membership = &metrics.membership_config;
        let log = membership.log_id().as_ref()?;
        let applied = metrics.last_applied.as_ref()?;
        (metrics.running_state.is_ok()
            && self.receiver.has_changed().is_ok()
            && (log.index < applied.index || log == applied)
            && membership.voter_ids().take(2).count() == 2
            && membership.voter_ids().any(|id| id == metrics.id))
        .then_some((log.leader_id.term, log.leader_id.node_id, log.index))
    }

    /// Copy the latest in-process Raft observation without Store or network IO.
    #[must_use]
    pub fn snapshot(&self) -> LocalDbRaftSnapshot {
        let metrics = self.receiver.borrow();
        LocalDbRaftSnapshot {
            running: metrics.running_state.is_ok(),
            node_id: metrics.id,
            current_term: metrics.current_term,
            current_leader: metrics.current_leader,
            last_applied_term: metrics.last_applied.as_ref().map(|log| log.leader_id.term),
            last_applied_index: metrics.last_applied.as_ref().map(|log| log.index),
        }
    }

    /// Wait for a new in-process observation. `false` means the Raft task
    /// closed its watch channel and no future sample can become fresh.
    pub async fn wait_for_change(&mut self) -> bool {
        self.receiver.changed().await.is_ok()
    }

    /// Plurx patch 33: wait until this node's database Raft core stops, and
    /// say how. OpenRaft's core publishes its terminal state as
    /// `running_state`: `Err(Fatal::Stopped)` after an ordinary
    /// `Raft::shutdown`, any other `Err` when it quit on a storage error or
    /// panicked. A watch closed while still reporting `Ok` means the core task
    /// ended without publishing, which only a panic does. Woken by the watch;
    /// no polling, no IO.
    pub async fn core_stopped(&mut self) -> LocalDbCoreStop {
        loop {
            let state = classify_core_state(&self.receiver.borrow_and_update().running_state);
            if let Some(stop) = state {
                return stop;
            }
            if self.receiver.changed().await.is_err() {
                return classify_core_state(&self.receiver.borrow().running_state).unwrap_or_else(
                    || {
                        LocalDbCoreStop::Fatal(
                            "the Raft core ended without reporting its state".to_owned(),
                        )
                    },
                );
            }
        }
    }

    /// Plurx patch 33: the core's fatal error if it has already quit, read
    /// from the same watch as [`Self::core_stopped`] without waiting, for a
    /// caller that already wakes on its own (startup's catch-up loops). An
    /// ordinary `Raft::shutdown` and a running core are `None`; a watch closed
    /// while still reporting `Ok` is the panic `core_stopped` reports.
    #[must_use]
    pub fn core_fatal(&self) -> Option<String> {
        match classify_core_state(&self.receiver.borrow().running_state) {
            Some(LocalDbCoreStop::Fatal(error)) => Some(error),
            Some(LocalDbCoreStop::Stopped) => None,
            None if self.receiver.has_changed().is_err() => {
                Some("the Raft core ended without reporting its state".to_owned())
            }
            None => None,
        }
    }
}

/// Plurx patch 33: how this node's database Raft core stopped.
#[cfg(feature = "sqlite")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalDbCoreStop {
    /// Stopped by `Raft::shutdown`: the process is stopping it on purpose.
    Stopped,
    /// Quit on its own: a storage error or a panic. It never serves again in
    /// this process.
    Fatal(String),
}

#[cfg(feature = "sqlite")]
fn classify_core_state(
    running_state: &Result<(), openraft::error::Fatal<NodeId>>,
) -> Option<LocalDbCoreStop> {
    match running_state {
        Ok(()) => None,
        Err(openraft::error::Fatal::Stopped) => Some(LocalDbCoreStop::Stopped),
        Err(fatal) => Some(LocalDbCoreStop::Fatal(fatal.to_string())),
    }
}

/// Singleton membership authority owned by the original local caller. A
/// competing local topology proposal requests closure and can retry admission.
#[cfg(feature = "sqlite")]
pub struct LocalSingletonWriteAuthority {
    _membership: crate::proposal_gate::MembershipHold,
    watch: LocalSingletonAuthorityWatch,
}

/// Observes the original authority without retaining its mutation exclusion.
#[cfg(feature = "sqlite")]
#[derive(Clone)]
pub struct LocalSingletonAuthorityWatch {
    membership_stop: crate::proposal_gate::MembershipStop,
    state: Arc<AppState>,
    metrics: watch::Receiver<RaftMetrics<NodeId, Node>>,
    applied: crate::AppliedMarkHandle,
    term: u64,
    membership: openraft::LogId<NodeId>,
    generation: u64,
}

#[cfg(feature = "sqlite")]
impl std::fmt::Debug for LocalSingletonAuthorityWatch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LocalSingletonAuthorityWatch")
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "sqlite")]
impl LocalSingletonWriteAuthority {
    /// An event handle for the original caller's existing driver.
    #[must_use]
    pub fn watch(&self) -> LocalSingletonAuthorityWatch {
        self.watch.clone()
    }

    /// Whether the original authority still applies.
    #[must_use]
    pub fn is_current(&self) -> bool {
        self.watch.is_current()
    }
}

#[cfg(feature = "sqlite")]
impl LocalSingletonAuthorityWatch {
    /// Check that the same boot, leader term, membership, and applied SQLite
    /// image still authorize new physical work.
    #[must_use]
    pub fn is_current(&self) -> bool {
        !self.membership_stop.is_stopped()
            && !self.state.is_shutting_down.load(Ordering::Acquire)
            && self.metrics.has_changed().is_ok()
            && singleton_leader(&self.metrics.borrow()) == Some((self.term, self.membership))
            && self.applied.generation() == self.generation
    }

    /// Resolve when the exact authority is broken. The caller polls this in
    /// its existing driver; the watch starts no background task.
    pub async fn invalidated(&self) {
        let mut metrics = self.metrics.clone();
        let image = self.applied.watch(&[]);
        while self.is_current() {
            tokio::select! {
                () = self.membership_stop.stopped() => return,
                () = image.changed() => return,
                result = metrics.changed() => {
                    if result.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(feature = "sqlite")]
fn singleton_leader(metrics: &RaftMetrics<NodeId, Node>) -> Option<(u64, openraft::LogId<NodeId>)> {
    let membership = &metrics.membership_config;
    (metrics.running_state.is_ok()
        && metrics.state == ServerState::Leader
        && metrics.current_leader == Some(metrics.id)
        && membership.membership().get_joint_config().len() == 1
        && membership.voter_ids().eq([metrics.id])
        && membership.nodes().map(|(id, _)| *id).eq([metrics.id])
        && crate::helpers::membership_is_applied(metrics))
    .then(|| {
        (
            metrics.current_term,
            membership.log_id().expect("applied membership"),
        )
    })
}

#[cfg(feature = "sqlite")]
pub(crate) async fn db_quorum_watermark_local(
    state: &Arc<AppState>,
) -> Result<DbQuorumWatermark, Error> {
    let before = state.raft_db.raft.metrics().borrow().clone();
    before.running_state?;

    let started = tokio::time::Instant::now();
    // Same absolute one-second budget as ensure_linearizable, now observed at
    // both of its existing boundaries. The apply wait remains mandatory.
    let deadline = started + Duration::from_secs(1);
    let result = tokio::time::timeout_at(deadline, state.raft_db.raft.get_read_log_id()).await;
    if started.elapsed() >= Duration::from_millis(100) {
        tracing::warn!(
            node = state.id,
            term = before.current_term,
            phase = "quorum_read",
            elapsed_ms = started.elapsed().as_millis() as u64,
            local_applied_index = before.last_applied.map(|log| log.index),
            timed_out = result.is_err(),
            "slow leader quorum watermark proof"
        );
    }
    let (read_log_id, applied) = result
        .map_err(|_| Error::Timeout("database quorum watermark proof timed out".into()))??;
    let committed = read_log_id
        .ok_or_else(|| Error::LeaderChange("database leader has no read index".into()))?;
    if applied.map(|log| log.index) < Some(committed.index) {
        let apply_started = tokio::time::Instant::now();
        let result = tokio::time::timeout_at(
            deadline,
            state
                .raft_db
                .raft
                .wait(None)
                .applied_index_at_least(Some(committed.index), "db_quorum_watermark"),
        )
        .await;
        if apply_started.elapsed() >= Duration::from_millis(100) {
            tracing::warn!(
                node = state.id,
                term = before.current_term,
                phase = "apply_wait",
                elapsed_ms = apply_started.elapsed().as_millis() as u64,
                total_elapsed_ms = started.elapsed().as_millis() as u64,
                pending_read_index = committed.index,
                local_applied_index = state
                    .raft_db
                    .raft
                    .metrics()
                    .borrow()
                    .last_applied
                    .map(|log| log.index),
                timed_out = result.is_err(),
                "slow leader quorum watermark proof"
            );
        }
        result
            .map_err(|_| Error::Timeout("database quorum watermark proof timed out".into()))?
            .map_err(|_| Error::LeaderChange("database stopped during quorum apply wait".into()))?;
    }
    let after = state.raft_db.raft.metrics().borrow().clone();
    after.running_state?;
    if after.state != ServerState::Leader
        || after.current_term != before.current_term
        || after.current_term != committed.leader_id.term
        || after.current_leader != Some(state.id)
        || committed.leader_id.node_id != state.id
    {
        return Err(Error::LeaderChange(
            "database leadership changed during quorum watermark proof".into(),
        ));
    }

    Ok(DbQuorumWatermark {
        term: after.current_term,
        leader_id: state.id,
        committed_index: committed.index,
        local_read_protocol_version: DB_LOCAL_READ_PROTOCOL_VERSION,
    })
}

impl Client {
    /// Ask this embedded database voter to materialize its current state as a
    /// Raft snapshot, returning the applied index the snapshot must cover.
    ///
    /// The no-op write is intentional. A restored database may predate the
    /// rebuilt Raft log, so its writer metadata needs one applied entry before
    /// OpenRaft can describe the preserved image in a transferable snapshot.
    /// The trigger returns after the command is accepted; callers that need
    /// publication must observe [`Self::metrics_db`].
    #[cfg(feature = "sqlite")]
    pub async fn trigger_db_snapshot(&self) -> Result<u64, Error> {
        let state = self.inner.state.as_ref().ok_or_else(|| {
            Error::Connect("database snapshot trigger requires a local node client".to_owned())
        })?;
        let applied = state
            .raft_db
            .client_write(QueryWrite::RTT)
            .await?
            .log_id
            .index;
        state.raft_db.raft.trigger().snapshot().await?;
        Ok(applied)
    }

    /// Ask this embedded database node, leader or follower, to build a
    /// snapshot of its own applied state without proposing an entry.
    ///
    /// [`Self::trigger_db_snapshot`] anchors its cut with an `RTT` entry, which
    /// only the leader can propose. A caller that anchors through the
    /// forwarding write path instead ([`Self::execute_acked`]) and waits for
    /// this node to apply that index uses this to cut on any member. The
    /// trigger returns after the command is accepted; callers that need
    /// publication must observe [`Self::metrics_db`].
    #[cfg(feature = "sqlite")]
    pub async fn trigger_local_db_snapshot(&self) -> Result<(), Error> {
        let state = self.inner.state.as_ref().ok_or_else(|| {
            Error::Connect("database snapshot trigger requires a local node client".to_owned())
        })?;
        state.raft_db.raft.trigger().snapshot().await?;
        Ok(())
    }

    /// Subscribe to database Raft metrics only when this client owns the local
    /// node. Remote clients return an error; this method never performs IO.
    #[cfg(feature = "sqlite")]
    pub fn local_db_raft_metrics(&self) -> Result<LocalDbRaftMetrics, Error> {
        let state = self.inner.state.as_ref().ok_or_else(|| {
            Error::Connect("local database Raft metrics require a local node client".to_owned())
        })?;
        Ok(LocalDbRaftMetrics {
            receiver: state.raft_db.raft.metrics(),
        })
    }

    /// Plurx patch 27: this node's applied mark — image generation, applied
    /// index and one revision per registered table. Remote clients return an
    /// error; this method never performs IO and has no HTTP fallback.
    #[cfg(feature = "sqlite")]
    pub fn local_db_applied_mark(&self) -> Result<crate::AppliedMarkHandle, Error> {
        let state = self.inner.state.as_ref().ok_or_else(|| {
            Error::Connect("the local applied mark requires a local node client".to_owned())
        })?;
        Ok(state.raft_db.applied_mark.handle())
    }

    /// Plurx patch 45: receive this node's read cuts, one per committed insert
    /// into `NodeConfig::applied_cut_table`. A new receiver replaces the last
    /// one. Remote clients return an error; there is no HTTP fallback.
    #[cfg(feature = "sqlite")]
    pub fn local_db_applied_cuts(&self) -> Result<crate::AppliedCutReceiver, Error> {
        let state = self.inner.state.as_ref().ok_or_else(|| {
            Error::Connect("local read cuts require a local node client".to_owned())
        })?;
        Ok(state.raft_db.applied_mark.cuts.subscribe())
    }

    /// Plurx patch 30: stop this node's database Raft from starting an
    /// election on its own timer, for the rest of this process. A stopping
    /// node calls it first so that it never campaigns again; it still votes,
    /// replicates and answers an explicit election trigger. Not persisted:
    /// the next start campaigns normally. Remote clients return an error;
    /// this method never performs IO and has no HTTP fallback.
    #[cfg(feature = "sqlite")]
    pub fn disable_local_db_elections(&self) -> Result<(), Error> {
        let state = self.inner.state.as_ref().ok_or_else(|| {
            Error::Connect("the local election switch requires a local node client".to_owned())
        })?;
        state.raft_db.raft.runtime_config().elect(false);
        Ok(())
    }

    /// The same caller-owned admission installed before listeners. Remote or
    /// unguarded local clients cannot manufacture a replacement context.
    pub fn local_membership_admission(
        &self,
    ) -> Result<Arc<dyn crate::membership_admission::MembershipAdmission>, Error> {
        self.inner
            .state
            .as_ref()
            .and_then(|state| state.membership_admission.clone())
            .ok_or_else(|| Error::Error("local startup membership admission is unavailable".into()))
    }

    /// Submit one promotion request after authenticated clock observation.
    /// There is deliberately no redirect/retry loop: a transport failure may
    /// mean the proposal was submitted, so callers must reconcile the applied
    /// watch rather than acquire a replacement proof and submit again.
    #[cfg(feature = "sqlite")]
    pub async fn promote_after_clock_observation(
        &self,
        deadline: time::Instant,
    ) -> Result<(), Error> {
        let state = self
            .inner
            .state
            .as_ref()
            .ok_or_else(|| Error::Error("startup promotion requires a local node".into()))?;
        let policy = state
            .membership_admission
            .as_ref()
            .ok_or_else(|| Error::Error("startup promotion requires installed admission".into()))?;
        // Capture before the first await, including any original refusal.
        let original = policy.prepare(
            crate::membership_admission::MembershipAcquisition::Promote { node_id: state.id },
        );
        let metrics = state.raft_db.raft.metrics().borrow().clone();
        if metrics
            .membership_config
            .voter_ids()
            .any(|id| id == state.id)
        {
            // Effective membership can precede application. This is already
            // submitted reconciliation, not authority for another proposal.
            return Ok(());
        }
        if !crate::helpers::membership_is_applied(&metrics) {
            return Err(Error::Error(
                "startup promotion requires applied membership".into(),
            ));
        }
        let local = metrics
            .membership_config
            .membership()
            .get_node(&state.id)
            .ok_or_else(|| {
                Error::Error("startup promotion target is absent from membership".into())
            })?;
        let leader_id = metrics
            .current_leader
            .ok_or_else(|| Error::Error("startup promotion has no current leader".into()))?;
        let leader = metrics
            .membership_config
            .membership()
            .get_node(&leader_id)
            .ok_or_else(|| {
                Error::Error("startup promotion leader is absent from membership".into())
            })?;
        let payload = crate::helpers::serialize(&crate::network::management::LearnerReq {
            node_id: state.id,
            addr_api: local.addr_api.clone(),
            addr_raft: local.addr_raft.clone(),
        })?;
        let scheme = if self.inner.tls_config.is_some() {
            "https"
        } else {
            "http"
        };
        let url = format!(
            "{scheme}://{}/cluster/become_member/sqlite",
            leader.addr_api
        );
        let client = self.inner.client.as_ref().ok_or_else(|| {
            Error::Error("startup promotion has no configured management client".into())
        })?;
        let request = client
            .post(url)
            .header(HEADER_NAME_SECRET, &state.secret_api)
            .body(payload);
        if time::Instant::now() >= deadline {
            return Err(Error::Error(
                "startup promotion budget expired before submission".into(),
            ));
        }
        original.redeem()?;
        let response = time::timeout_at(deadline, request.send())
            .await
            .map_err(|_| {
                Error::Error("startup promotion outcome is unknown after deadline".into())
            })??;
        if response.status().is_success() {
            return Ok(());
        }
        let error = time::timeout_at(deadline, response.json::<Error>())
            .await
            .map_err(|_| {
                Error::Error("startup promotion response is unknown after deadline".into())
            })??;
        Err(error)
    }

    /// Activate deferred vendor jobs only after this actual local member has
    /// applied its vote. Repeated completion never starts a second job owner.
    #[cfg(feature = "sqlite")]
    pub fn finish_clock_observation(&self) -> Result<(), Error> {
        let state = self
            .inner
            .state
            .as_ref()
            .ok_or_else(|| Error::Error("startup completion requires a local node".into()))?;
        let metrics = state.raft_db.raft.metrics().borrow().clone();
        if !crate::helpers::membership_is_applied(&metrics)
            || !metrics
                .membership_config
                .voter_ids()
                .any(|id| id == state.id)
        {
            return Err(Error::Error(
                "startup completion requires an applied local vote".into(),
            ));
        }
        #[cfg(feature = "backup")]
        if let Some(config) = state
            .startup_backup
            .lock()
            .map_err(|_| Error::Error("startup backup ownership lock is poisoned".into()))?
            .take()
        {
            crate::backup::start_cron(
                self.clone(),
                config,
                #[cfg(feature = "s3")]
                state.s3_config.clone(),
            );
        }
        Ok(())
    }

    /// Obtain the process-local database snapshot instrumentation handle.
    ///
    /// Remote clients fail immediately. Reading this handle performs no
    /// management request, storage operation, allocation, or lock acquisition.
    #[cfg(feature = "sqlite")]
    pub fn local_db_snapshot_metrics(&self) -> Result<crate::LocalDbSnapshotMetrics, Error> {
        self.inner.state.as_ref().ok_or_else(|| {
            Error::Connect("local database snapshot metrics require a local node client".to_owned())
        })?;
        Ok(crate::LocalDbSnapshotMetrics::new())
    }

    /// Obtain this embedded node's process-local snapshot transport handle.
    /// Reading it performs no Store or network operation.
    #[cfg(feature = "sqlite")]
    pub fn local_snapshot_transport_status(
        &self,
    ) -> Result<crate::LocalSnapshotTransportStatus, Error> {
        let state = self.inner.state.as_ref().ok_or_else(|| {
            Error::Connect("local snapshot transport status requires a local node client".into())
        })?;
        Ok(state.snapshot_transport.clone())
    }

    /// Read one node from this embedded node's current committed Raft membership.
    /// A 404 is expected during rolling upgrades and means unavailable.
    #[cfg(feature = "sqlite")]
    pub async fn snapshot_transport_status_sqlite(
        &self,
        peer_node_id: NodeId,
    ) -> Result<Option<crate::SnapshotTransportStatus>, Error> {
        let state = self.inner.state.as_ref().ok_or_else(|| {
            Error::Connect("peer transport status requires a local node client".into())
        })?;
        let peer = snapshot_transport_peer_from_current_membership(
            &state.raft_db.raft.metrics(),
            peer_node_id,
        )?;
        request_snapshot_transport_status_sqlite(
            self.inner.client.as_ref().ok_or_else(|| {
                Error::Connect("snapshot transport HTTP client is unavailable".into())
            })?,
            self.inner.api_secret.as_deref().ok_or_else(|| {
                Error::Connect("snapshot transport API secret is unavailable".into())
            })?,
            self.inner.tls_config.is_some(),
            &peer,
        )
        .await
    }

    /// Obtain the process-local database WAL status handle.
    ///
    /// The handle reads only the live log store's owned locks and never opens
    /// or walks WAL files. Remote clients fail immediately.
    #[cfg(feature = "sqlite")]
    pub fn local_db_wal_status(&self) -> Result<hiqlite_wal::WalStatusHandle, Error> {
        let state = self.inner.state.as_ref().ok_or_else(|| {
            Error::Connect("local database WAL status requires a local node client".to_owned())
        })?;
        Ok(state.raft_db.wal_status.clone())
    }

    /// Obtain a commit watermark after the database leader has confirmed its
    /// current term with a quorum and applied through the returned read index.
    ///
    /// A follower forwards this narrow request over Hiqlite's authenticated
    /// leader stream. The method performs no SQL or state-machine mutation.
    #[cfg(feature = "sqlite")]
    pub async fn db_quorum_watermark(&self) -> Result<DbQuorumWatermark, Error> {
        self.retry_db_after_leader_change(|| self.db_quorum_watermark_req())
            .await
    }

    #[cfg(feature = "sqlite")]
    async fn db_quorum_watermark_req(&self) -> Result<DbQuorumWatermark, Error> {
        if let Some(state) = self.is_leader_db_with_state().await {
            db_quorum_watermark_local(state).await
        } else {
            let mut rows = self
                .query_remote_req(
                    crate::store::state_machine::sqlite::state_machine::Query {
                        sql: DB_QUORUM_WATERMARK_MARKER.into(),
                        params: Vec::new(),
                    },
                    true,
                )
                .await?;
            if rows.len() != 1 {
                return Err(Error::Connect(
                    "database quorum watermark returned an invalid response".into(),
                ));
            }
            rows.swap_remove(0).into_db_quorum_watermark()
        }
    }

    /// Bind a local leader's completely applied singleton SQLite authority
    /// while effective local membership proposals request closure and retry.
    /// Sample the general proposal gate without waiting, then apply an
    /// ordered fence. SQL and incoming consensus continue during the hold.
    #[cfg(feature = "sqlite")]
    pub async fn try_hold_local_singleton_write_authority(
        &self,
        deadline: time::Instant,
    ) -> Result<Option<LocalSingletonWriteAuthority>, Error> {
        let state = self.inner.state.as_ref().ok_or_else(|| {
            Error::Connect("singleton write authority requires the local node client".into())
        })?;
        let db = &state.raft_db;
        let metrics = db.raft.metrics();
        let Some((term, membership)) = singleton_leader(&metrics.borrow()) else {
            return Ok(None);
        };
        let applied = db.applied_mark.handle();
        let generation = applied.generation();
        if time::Instant::now() >= deadline || generation % 2 != 0 {
            return Ok(None);
        }
        let Some(membership_hold) = db.proposals.try_hold_membership() else {
            return Ok(None);
        };
        let Some(proposals) = db.proposals.try_hold() else {
            return Ok(None);
        };
        drop(proposals);
        let stop = membership_hold.stop();
        let proof = async {
            // A prior proposal may have reached the actor before its observer
            // was cancelled. An ordered RTT entry covers that unapplied tail
            // without holding back ordinary proposals or changing any rows.
            let fence = state
                .raft_db
                .client_write(QueryWrite::RTT)
                .await
                .ok()?
                .log_id;
            let watermark = db_quorum_watermark_local(state).await.ok()?;
            if fence.leader_id.term != term
                || fence.leader_id.node_id != state.id
                || watermark.term != term
                || watermark.leader_id != state.id
                || watermark.committed_index < fence.index
                || applied.applied_index() < watermark.committed_index
            {
                return None;
            }
            // Inspect the same actor that processes membership proposals.
            // Its watch can still be behind an accepted but uncommitted change.
            let node_id = state.id;
            let current = db
                .raft
                .with_raft_state(move |raft| {
                    let vote = raft.vote_ref();
                    let roster = &raft.membership_state;
                    raft.server_state == ServerState::Leader
                        && vote.is_committed()
                        && vote.leader_id().term == term
                        && vote.leader_id().node_id == node_id
                        && roster.committed().log_id() == &Some(membership)
                        && roster.effective() == roster.committed()
                })
                .await
                .ok()?;
            current.then_some(())
        };
        let proven = tokio::select! {
            () = stop.stopped() => false,
            result = time::timeout_at(deadline, proof) => matches!(result, Ok(Some(()))),
        };
        if !proven || time::Instant::now() >= deadline {
            return Ok(None);
        }
        let authority = LocalSingletonWriteAuthority {
            watch: LocalSingletonAuthorityWatch {
                membership_stop: membership_hold.stop(),
                state: Arc::clone(state),
                metrics,
                applied,
                term,
                membership,
                generation,
            },
            _membership: membership_hold,
        };
        Ok(authority.is_current().then_some(authority))
    }

    /// Plurx patch 31: stop new database proposals on this node until the
    /// returned hold drops. The hold waits for in-flight permits; new
    /// proposals wait rather than fail. A cancelled caller's entry may still
    /// be queued in the Raft core, so callers must not treat the hold as proof
    /// that the log stopped. Returns `None` when the hold cannot be taken by
    /// `deadline` (an in-flight proposal can hang when quorum is lost), so a
    /// caller never blocks past its own budget. Local clients only; no IO.
    #[cfg(feature = "sqlite")]
    pub async fn hold_local_db_proposals(
        &self,
        deadline: time::Instant,
    ) -> Result<Option<crate::ProposalHold>, Error> {
        let state = self.inner.state.as_ref().ok_or_else(|| {
            Error::Connect("the local proposal hold requires a local node client".to_owned())
        })?;
        Ok(state.raft_db.proposals.hold_until(deadline).await)
    }

    /// Plurx patch 31: wait, by `deadline`, for this node's own database Raft
    /// metrics to satisfy `condition`, woken by each metrics change rather than
    /// by polling. Local clients only.
    #[cfg(feature = "sqlite")]
    pub async fn wait_local_db_metrics<F>(
        &self,
        deadline: time::Instant,
        condition: F,
    ) -> Result<RaftMetrics<NodeId, Node>, Error>
    where
        F: Fn(&RaftMetrics<NodeId, Node>) -> bool + Send,
    {
        let state = self.inner.state.as_ref().ok_or_else(|| {
            Error::Connect("the local metrics wait requires a local node client".to_owned())
        })?;
        let budget = deadline.saturating_duration_since(time::Instant::now());
        state
            .raft_db
            .raft
            .wait(Some(budget))
            .metrics(condition, "local database Raft condition")
            .await
            .map_err(|error| Error::Timeout(error.to_string()))
    }

    /// Plurx patch 44: the entry this node's own storage refuses, and since
    /// when. Local clients only.
    #[cfg(feature = "sqlite")]
    pub fn local_db_held_entry(
        &self,
    ) -> Result<tokio::sync::watch::Receiver<Option<crate::HeldEntry>>, Error> {
        let state = self.inner.state.as_ref().ok_or_else(|| {
            Error::Connect("the held entry requires a local node client".to_owned())
        })?;
        Ok(state.raft_db.storage_drain.held())
    }

    /// Plurx patch 44: start no further proposal to this node's database Raft
    /// until the returned guard drops. Unlike [`Self::hold_local_db_proposals`]
    /// it does not wait for those in flight. Local clients only.
    #[cfg(feature = "sqlite")]
    pub async fn close_local_db_proposals(&self) -> Result<crate::ProposalsClosed, Error> {
        let state = self.inner.state.as_ref().ok_or_else(|| {
            Error::Connect("closing local proposals requires a local node client".to_owned())
        })?;
        Ok(state.raft_db.proposals.close().await)
    }

    /// Bound this node's own database to `pages`, so its writer meets a
    /// genuine `SQLITE_FULL`. Not replicated.
    #[cfg(feature = "validation-test-helpers")]
    pub async fn validation_limit_local_db_pages(&self, pages: u32) -> Result<(), Error> {
        let state = self.inner.state.as_ref().ok_or_else(|| {
            Error::Connect("the page limit requires a local node client".to_owned())
        })?;
        use crate::store::state_machine::sqlite::writer::WriterRequest;
        let (ack, limited) = tokio::sync::oneshot::channel();
        state
            .raft_db
            .sql_writer
            .send_async(WriterRequest::LimitDatabasePages { pages, ack })
            .await
            .map_err(|error| Error::Channel(error.to_string()))?;
        limited
            .await
            .map_err(|error| Error::Channel(error.to_string()))
    }

    /// Get cluster metrics for the database Raft.
    #[cfg(feature = "sqlite")]
    pub async fn metrics_db(&self) -> Result<RaftMetrics<NodeId, Node>, Error> {
        if let Some(state) = &self.inner.state {
            let metrics = state.raft_db.raft.metrics().borrow().clone();
            Ok(metrics)
        } else {
            let url = self
                .build_addr("/cluster/metrics/sqlite", &self.inner.leader_db)
                .await;
            self.get_metrics_remote(url).await
        }
    }

    /// Get cluster metrics for the cache Raft.
    #[cfg(feature = "cache")]
    pub async fn metrics_cache(&self) -> Result<RaftMetrics<NodeId, Node>, Error> {
        if let Some(state) = &self.inner.state {
            let metrics = state.raft_cache.raft.metrics().borrow().clone();
            Ok(metrics)
        } else {
            let url = self
                .build_addr("/cluster/metrics/cache", &self.inner.leader_cache)
                .await;
            self.get_metrics_remote(url).await
        }
    }

    // This is separated from the `self.send_with_retry_db()` to avoid recursion on leader unreachable
    pub(crate) async fn get_metrics_remote(
        &self,
        url: String,
    ) -> Result<RaftMetrics<NodeId, Node>, Error> {
        // Ordinary local metrics remain in-process. Missing-leader recovery may
        // deliberately query a configured peer while the resumed local watch
        // has not republished the current leader.
        debug_assert!(
            self.inner.api_secret.is_some(),
            "api_secret should always exist for remote clients"
        );

        let res = self
            .inner
            .client
            .as_ref()
            .unwrap()
            .get(url)
            .header(HEADER_NAME_SECRET, self.inner.api_secret.as_ref().unwrap())
            .send()
            .await?;

        if res.status().is_success() {
            let bytes = res.bytes().await?;
            let resp = deserialize(bytes.as_ref())?;
            Ok(resp)
        } else {
            let err = res.json::<Error>().await?;
            Err(err)
        }
    }

    /// Check the cluster health state for the database Raft.
    #[cfg(feature = "sqlite")]
    pub async fn is_healthy_db(&self) -> Result<(), Error> {
        let metrics = self.metrics_db().await?;
        metrics.running_state?;
        if metrics.current_leader.is_some() {
            if metrics.state == ServerState::Learner
                || metrics.state == ServerState::Follower
                || metrics.state == ServerState::Leader
            {
                Ok(())
            } else {
                Err(Error::Connect(format!(
                    "The DB leader voting process has not finished yet - server state: {:?}",
                    metrics.state
                )))
            }
        } else {
            // tracing::error!("Unhealthy DB");
            Err(Error::LeaderChange(
                "The DB leader voting process has not finished yet".into(),
            ))
        }
    }

    /// Check the cluster health state for the cache Raft.
    #[cfg(feature = "cache")]
    pub async fn is_healthy_cache(&self) -> Result<(), Error> {
        let metrics = self.metrics_cache().await?;
        metrics.running_state?;
        if metrics.current_leader.is_some() {
            if metrics.state == ServerState::Learner
                || metrics.state == ServerState::Follower
                || metrics.state == ServerState::Leader
            {
                Ok(())
            } else {
                Err(Error::Connect(format!(
                    "The cache leader voting process has not finished yet - server state: {:?}",
                    metrics.state
                )))
            }
        } else {
            // tracing::error!("Unhealthy cache");
            Err(Error::LeaderChange(
                "The cache leader voting process has not finished yet".into(),
            ))
        }
    }

    /// Wait until the database Raft is healthy.
    #[cfg(feature = "sqlite")]
    pub async fn wait_until_healthy_db(&self) {
        loop {
            match self.is_healthy_db().await {
                Ok(_) => {
                    return;
                }
                Err(err) => {
                    debug!("Waiting for healthy Raft DB: {:?}", err);
                    // tracing::warn!("Waiting for healthy Raft DB");
                    info!("Waiting for healthy Raft DB");
                    time::sleep(Duration::from_millis(500)).await;
                }
            }
        }
    }

    /// Wait until the cache Raft is healthy.
    #[cfg(feature = "cache")]
    pub async fn wait_until_healthy_cache(&self) {
        loop {
            match self.is_healthy_cache().await {
                Ok(_) => {
                    return;
                }
                Err(err) => {
                    debug!("Waiting for healthy Raft cache: {:?}", err);
                    info!("Waiting for healthy Raft cache");
                    time::sleep(Duration::from_millis(500)).await;
                }
            }
        }
    }

    /// Whether the staged factory transferred actual listener ownership.
    pub fn has_retained_startup_resources(&self) -> bool {
        self.inner
            .startup_listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// Drain a handed-off staged node without leave/remove proposals or an
    /// outer cancellation deadline. The caller must retain this future and
    /// its directory lease through terminal completion.
    pub async fn shutdown_retained_startup(&self) -> Result<(), Error> {
        let _drain = self.inner.startup_drain.lock().await;
        let state = self.inner.state.as_ref().ok_or_else(|| {
            Error::Error("retained startup cleanup requires a local client".into())
        })?;
        state.is_shutting_down.store(true, Ordering::Relaxed);
        if let Some(listeners) = self
            .inner
            .startup_listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            listeners.stop_admitting();
        }
        // Shut admission for both groups before awaiting either group's work.
        #[cfg(feature = "cache")]
        {
            state
                .raft_cache
                .is_raft_stopped
                .store(true, Ordering::Relaxed);
            state.raft_cache.snapshot_executor.request_shutdown();
        }
        #[cfg(feature = "sqlite")]
        {
            state.raft_db.is_raft_stopped.store(true, Ordering::Relaxed);
            state.raft_db.snapshot_executor.request_shutdown();
            state.raft_db.storage_drain.release_held_entries();
        }
        #[cfg(feature = "cache")]
        {
            state
                .raft_cache
                .is_raft_stopped
                .store(true, Ordering::Relaxed);
            state.raft_cache.snapshot_executor.request_shutdown();
            while !state
                .raft_cache
                .snapshot_executor
                .wait_for_shutdown(Duration::from_secs(5))
                .await
            {
                tracing::warn!("retained startup cleanup still owns accepted cache snapshot work");
            }
            state.raft_cache.raft.shutdown().await?;
            if let Some(wal) = &state.raft_cache.shutdown_handle {
                wal.shutdown().await?;
            }
        }
        #[cfg(feature = "sqlite")]
        {
            state.raft_db.is_raft_stopped.store(true, Ordering::Relaxed);
            state.raft_db.snapshot_executor.request_shutdown();
            state.raft_db.storage_drain.release_held_entries();
            while !state
                .raft_db
                .snapshot_executor
                .wait_for_shutdown(Duration::from_secs(5))
                .await
            {
                tracing::warn!("retained startup cleanup still owns accepted SQLite snapshot work");
            }
            state.raft_db.raft.shutdown().await?;
            state.raft_db.storage_drain.request_retirement();
            state.raft_db.storage_drain.wait().await;
            // Plurx patch 34: the SQL writer's shutdown removes the lock file,
            // so it runs whatever the WAL's shutdown returns (a WAL whose
            // writer died on an IO error fails here) and a clean stop is not
            // mistaken for a crash by the next start's auto-heal.
            let wal = state.raft_db.shutdown_handle.shutdown().await;
            let (tx, rx) = tokio::sync::oneshot::channel();
            state
                .raft_db
                .sql_writer
                .send_async(WriterRequest::Shutdown(tx))
                .await
                .map_err(|error| Error::Error(error.to_string().into()))?;
            rx.await
                .map_err(|error| Error::Error(error.to_string().into()))?;
            wal?;
        }
        // Plurx patch 42: this signal alone stops the client streams. A
        // `ClientStreamReq::Shutdown` queued behind other requests is never
        // read while a stream reconnects, and the queue holds one: the last
        // voter to stop waited forever for a peer that was already gone.
        self.inner.stream_shutdown.send_replace(true);
        let handles = self
            .inner
            .background_handles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect::<Vec<_>>();
        for handle in handles {
            handle
                .await
                .map_err(|error| Error::Error(error.to_string().into()))?;
        }
        let listeners = self
            .inner
            .startup_listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(mut listeners) = listeners {
            listeners.finish().await?;
        }
        #[cfg(feature = "sqlite")]
        {
            // The state still owns a clone of the unmanaged SQLite pool.
            // Waiting for the writer and Raft does not release those handles.
            // All producers have retired above. Remove each reader, including
            // any last checked-out lease, before admitting a directory move.
            let readers = &state.raft_db.read_pool;
            while readers.status().size > 0 {
                let reader = readers
                    .remove()
                    .await
                    .map_err(|error| Error::Error(error.to_string().into()))?;
                reader
                    .close()
                    .map_err(|(_, error)| Error::Error(error.to_string().into()))?;
            }
            readers.close();
        }
        Ok(())
    }

    /// Ordinary client shutdown retains its existing rolling-release policy.
    pub async fn shutdown(&self) -> Result<(), Error> {
        let primary = if let Some(state) = &self.inner.state {
            match tokio::time::timeout(
                RAFT_SHUTDOWN_TIMEOUT,
                Self::shutdown_execute(
                    state,
                    #[cfg(feature = "cache")]
                    self.inner.tls_config.is_some(),
                    #[cfg(feature = "cache")]
                    self.inner.tls_no_verify,
                    #[cfg(feature = "cache")]
                    &self.inner.tx_client_cache,
                    #[cfg(feature = "sqlite")]
                    &self.inner.tx_client_db,
                    &self.inner.tx_shutdown,
                ),
            )
            .await
            {
                Ok(result) => result,
                Err(_) => Err(Error::Error(
                    "Timeout reached while shutting down Raft".into(),
                )),
            }
        } else {
            Ok(())
        };

        self.inner.stream_shutdown.send_replace(true);
        let handles = self
            .inner
            .background_handles
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .drain(..)
            .collect::<Vec<_>>();
        let mut cleanup_error = None;
        for mut handle in handles {
            match tokio::time::timeout(Duration::from_secs(2), &mut handle).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    if cleanup_error.is_none() {
                        cleanup_error = Some(Error::Error(error.to_string().into()));
                    }
                }
                Err(_) => {
                    handle.abort();
                    let _ = handle.await;
                    if cleanup_error.is_none() {
                        cleanup_error = Some(Error::Error(
                            "Timeout reached while closing a client background task".into(),
                        ));
                    }
                }
            }
        }
        if let Err(error) = primary {
            Err(error)
        } else if let Some(error) = cleanup_error {
            Err(error)
        } else {
            Ok(())
        }
    }

    #[allow(unused_assignments)]
    #[allow(unused_variables)]
    pub(crate) async fn shutdown_execute(
        state: &Arc<AppState>,
        #[cfg(feature = "cache")] with_tls: bool,
        #[cfg(feature = "cache")] tls_no_verify: bool,
        #[cfg(feature = "cache")] tx_client_cache: &flume::Sender<ClientStreamReq>,
        #[cfg(feature = "sqlite")] tx_client_db: &flume::Sender<ClientStreamReq>,
        tx_shutdown: &Option<watch::Sender<bool>>,
    ) -> Result<(), Error> {
        info!("Starting Node shutdown");

        #[allow(unused_mut)]
        let mut is_single_instance: bool;
        #[cfg(feature = "cache")]
        {
            let node_count = state
                .raft_cache
                .raft
                .metrics()
                .borrow()
                .membership_config
                .nodes()
                .count();
            is_single_instance = node_count == 1;
        }
        #[cfg(feature = "sqlite")]
        {
            let node_count = state
                .raft_db
                .raft
                .metrics()
                .borrow()
                .membership_config
                .nodes()
                .count();
            is_single_instance = node_count == 1;
        }

        state.is_shutting_down.store(true, Ordering::Relaxed);

        // This pre-shutdown delay is not strictly necessary, but it makes rolling releases
        // smoother, especially with ephemeral storage. It also allows to set a ready check
        // interval of 3 seconds while it will still catch it before it actually starts the
        // shutdown, so services can stop sending requests to this node.
        if !is_single_instance {
            time::sleep(Duration::from_millis(9500)).await;
        }

        #[cfg(feature = "cache")]
        {
            let mut metrics = state.raft_cache.raft.metrics().borrow().clone();

            for _ in 0..5 {
                if metrics.current_leader.is_some() {
                    break;
                }
                info!("Delaying cache cluster leave because of no existing leader");
                time::sleep(Duration::from_secs(1)).await;
                metrics = state.raft_cache.raft.metrics().borrow().clone();
            }

            if !state.raft_cache.cache_storage_disk {
                // If we run an entirely in-memory cache and therefore lose the Raft state
                // and membership between restarts, we should always leave the cluster cleanly
                // before doing a shutdown.
                info!("Leaving in-memory-only cache cluster");

                let client = crate::http_client::build_http_client(tls_no_verify);
                let scheme = if with_tls { "https" } else { "http" };

                if metrics.current_leader == Some(state.id) {
                    if let Err(err) = management::leave_cluster_exec(
                        state,
                        &crate::app_state::RaftType::Cache,
                        ClusterLeaveReq {
                            node_id: state.id,
                            stay_as_learner: false,
                        },
                    )
                    .await
                    {
                        tracing::error!("Error leaving the Cache cluster: {:?}", err);
                    }
                } else if let Err(err) = crate::init::leave_remote_cluster(
                    state,
                    &crate::app_state::RaftType::Cache,
                    &client,
                    scheme,
                    state.id,
                    &state.nodes,
                    0,
                    false,
                )
                .await
                {
                    tracing::error!("Error leaving the Cache cluster: {:?}", err);
                }

                info!("Left in-memory-only cache cluster successfully");
            }

            info!("Shutting down raft cache layer");

            // TODO as soon openraft-0.10 is out, we will be able to trigger a pre-emptive
            //  leader switch, if this node is the leader. This will smoth out things even more.

            state
                .raft_cache
                .is_raft_stopped
                .store(true, Ordering::Relaxed);
            state.raft_cache.snapshot_executor.request_shutdown();
            if !state
                .raft_cache
                .snapshot_executor
                .wait_for_shutdown(Duration::from_secs(5))
                .await
            {
                return Err(Error::Error(
                    "cache snapshot executor still owns work during shutdown".into(),
                ));
            }
            // Keep the Raft core and state-machine worker alive until every
            // accepted snapshot operation has relinquished ownership. Core
            // shutdown can close the install response before the inner
            // durable apply has finished, which would make a later WAL/cache
            // shutdown race that still-running work.
            state.raft_cache.raft.shutdown().await?;
            if let Some(handle) = &state.raft_cache.shutdown_handle {
                handle.shutdown().await?;
            }
            let _ = tx_client_cache.send_async(ClientStreamReq::Shutdown).await;
        };

        #[cfg(feature = "sqlite")]
        {
            info!("Shutting down raft sqlite layer");

            for _ in 0..5 {
                if state
                    .raft_db
                    .raft
                    .metrics()
                    .borrow()
                    .current_leader
                    .is_some()
                {
                    break;
                }
                info!("Delaying sqlite raft shutdown because of no existing leader");
                time::sleep(Duration::from_secs(1)).await;
            }

            // TODO as soon openraft-0.10 is out, we will be able to trigger a pre-emptive
            //  leader switch, if this node is the leader. This will smoth out things even more.

            state.raft_db.is_raft_stopped.store(true, Ordering::Relaxed);

            state.raft_db.snapshot_executor.request_shutdown();
            state.raft_db.storage_drain.release_held_entries();
            if !state
                .raft_db
                .snapshot_executor
                .wait_for_shutdown(Duration::from_secs(5))
                .await
            {
                return Err(Error::Error(
                    "sqlite snapshot executor still owns work during shutdown".into(),
                ));
            }
            state.raft_db.raft.shutdown().await?;
            state.raft_db.storage_drain.request_retirement();
            state.raft_db.storage_drain.wait().await;
            info!("Shutting down sqlite logs writer");
            // Plurx patch 34: the SQL writer's shutdown removes the lock file,
            // so it runs whatever the WAL's shutdown returns (a WAL whose
            // writer died on an IO error fails here) and a clean stop is not
            // mistaken for a crash by the next start's auto-heal.
            let wal = state.raft_db.shutdown_handle.shutdown().await;
            if let Err(error) = &wal {
                tracing::error!("sqlite logs writer shutdown failed: {error}");
            }

            info!("Shutting down sqlite writer");
            let (tx_sm, rx_sm) = tokio::sync::oneshot::channel();
            state
                .raft_db
                .sql_writer
                .send_async(WriterRequest::Shutdown(tx_sm))
                .await
                .map_err(|error| Error::Error(error.to_string().into()))?;
            rx_sm
                .await
                .map_err(|error| Error::Error(error.to_string().into()))?;
            wal?;

            let _ = tx_client_db.send_async(ClientStreamReq::Shutdown).await;
        }

        if let Some(tx) = tx_shutdown {
            tx.send(true)
                .expect("The global Hiqlite shutdown handler to always listen");
        }

        info!("Shutdown complete");
        Ok(())
    }
}

#[cfg(feature = "sqlite")]
fn snapshot_transport_peer_from_current_membership(
    metrics: &watch::Receiver<RaftMetrics<NodeId, Node>>,
    peer_node_id: NodeId,
) -> Result<Node, Error> {
    metrics
        .borrow()
        .membership_config
        .membership()
        .get_node(&peer_node_id)
        .cloned()
        .ok_or_else(|| {
            Error::Config("transport status peer is absent from the current Raft membership".into())
        })
}

#[cfg(feature = "sqlite")]
async fn read_snapshot_transport_status_body(
    mut response: reqwest::Response,
) -> Result<Vec<u8>, Error> {
    let declared_length = response.content_length();
    if declared_length
        .is_some_and(|length| length > SNAPSHOT_TRANSPORT_STATUS_MAX_RESPONSE_BYTES as u64)
    {
        return Err(Error::Request(format!(
            "snapshot transport status response exceeds the {} byte limit",
            SNAPSHOT_TRANSPORT_STATUS_MAX_RESPONSE_BYTES
        )));
    }

    let initial_capacity = declared_length
        .and_then(|length| usize::try_from(length).ok())
        .unwrap_or_default()
        .min(SNAPSHOT_TRANSPORT_STATUS_MAX_RESPONSE_BYTES);
    let mut body = Vec::with_capacity(initial_capacity);
    while let Some(chunk) = response.chunk().await? {
        let Some(next_length) = body.len().checked_add(chunk.len()) else {
            return Err(Error::Request(
                "snapshot transport status response length overflowed".to_owned(),
            ));
        };
        if next_length > SNAPSHOT_TRANSPORT_STATUS_MAX_RESPONSE_BYTES {
            return Err(Error::Request(format!(
                "snapshot transport status response exceeds the {} byte limit",
                SNAPSHOT_TRANSPORT_STATUS_MAX_RESPONSE_BYTES
            )));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(feature = "sqlite")]
async fn request_snapshot_transport_status_sqlite(
    client: &reqwest::Client,
    api_secret: &str,
    tls: bool,
    peer: &Node,
) -> Result<Option<crate::SnapshotTransportStatus>, Error> {
    let scheme = if tls { "https" } else { "http" };
    let response = client
        .get(format!(
            "{scheme}://{}/cluster/transport/sqlite",
            peer.addr_api
        ))
        .header(HEADER_NAME_SECRET, api_secret)
        .timeout(Duration::from_secs(1))
        .send()
        .await?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let body = read_snapshot_transport_status_body(response).await?;
    if status.is_success() {
        return Ok(Some(serde_json::from_slice(&body)?));
    }
    Err(serde_json::from_slice::<Error>(&body)?)
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::{
        request_snapshot_transport_status_sqlite, snapshot_transport_peer_from_current_membership,
        RAFT_SHUTDOWN_TIMEOUT, SNAPSHOT_TRANSPORT_STATUS_MAX_RESPONSE_BYTES,
    };
    use crate::Node;
    use openraft::{Membership, RaftMetrics, StoredMembership};
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn serve_transport_response(
        status: &'static str,
        body: String,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind private transport test listener");
        let address = listener.local_addr().expect("read test listener address");
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept request");
            let mut request = vec![0_u8; 4096];
            let read = socket.read(&mut request).await.expect("read request");
            let request = String::from_utf8_lossy(&request[..read]).to_ascii_lowercase();
            assert!(request.starts_with("get /cluster/transport/sqlite http/1.1\r\n"));
            assert!(request.contains("x-api-secret: exact-test-secret\r\n"));
            let response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            socket
                .write_all(response.as_bytes())
                .await
                .expect("write response");
            socket.flush().await.expect("flush response");
        });
        (address.to_string(), task)
    }

    async fn serve_transport_response_without_length(
        body: Vec<u8>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind private transport test listener");
        let address = listener.local_addr().expect("read test listener address");
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept request");
            let mut request = vec![0_u8; 4096];
            let read = socket.read(&mut request).await.expect("read request");
            let request = String::from_utf8_lossy(&request[..read]).to_ascii_lowercase();
            assert!(request.starts_with("get /cluster/transport/sqlite http/1.1\r\n"));
            assert!(request.contains("x-api-secret: exact-test-secret\r\n"));
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n",
                )
                .await
                .expect("write response headers");
            // The client is expected to close as soon as it detects the limit,
            // so a reset while writing the deliberately oversized tail is valid.
            let _ = socket.write_all(&body).await;
            let _ = socket.flush().await;
        });
        (address.to_string(), task)
    }

    #[tokio::test]
    async fn production_transport_client_uses_exact_authenticated_route_and_accepts_404() {
        let expected = crate::SnapshotTransportStatus {
            schema_version: 1,
            observing_node_id: 2,
            observed_at_unix_ms: 17,
            owned_async_tasks: 0,
            raft_connection_async_tasks: 0,
            raft_connections: Vec::new(),
            observations: Vec::new(),
            local_request_started_at: None,
            local_receipt_at: None,
        };
        let (address, server) = serve_transport_response(
            "200 OK",
            serde_json::to_string(&expected).expect("serialize status"),
        )
        .await;
        let peer = Node {
            id: 2,
            addr_raft: "127.0.0.1:1".to_owned(),
            addr_api: address,
        };
        // `reqwest` here is `rustls-no-provider`; name the provider before
        // building a client. See `http_client::ensure_rustls_crypto_provider`.
        crate::http_client::ensure_rustls_crypto_provider();
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("build test client");
        let actual =
            request_snapshot_transport_status_sqlite(&client, "exact-test-secret", false, &peer)
                .await
                .expect("read status")
                .expect("status exists");
        server.await.expect("join status server");
        assert_eq!(actual, expected);

        let (address, server) = serve_transport_response("404 Not Found", String::new()).await;
        let peer = Node {
            addr_api: address,
            ..peer
        };
        assert!(request_snapshot_transport_status_sqlite(
            &client,
            "exact-test-secret",
            false,
            &peer,
        )
        .await
        .expect("404 is compatible")
        .is_none());
        server.await.expect("join 404 server");
    }

    #[test]
    fn snapshot_transport_peer_tracks_current_raft_membership_for_new_learner() {
        let voter = Node {
            id: 1,
            addr_raft: "127.0.0.1:8101".to_owned(),
            addr_api: "127.0.0.1:8201".to_owned(),
        };
        let learner = Node {
            id: 3,
            addr_raft: "127.0.0.1:8103".to_owned(),
            addr_api: "127.0.0.1:8203".to_owned(),
        };
        let mut metrics = RaftMetrics::<u64, Node>::new_initial(1);
        metrics.membership_config = Arc::new(StoredMembership::new(
            None,
            Membership::new(
                vec![BTreeSet::from([voter.id])],
                BTreeMap::from([(voter.id, voter)]),
            ),
        ));
        let (sender, receiver) = tokio::sync::watch::channel(metrics.clone());
        assert!(snapshot_transport_peer_from_current_membership(&receiver, learner.id).is_err());

        metrics.membership_config = Arc::new(StoredMembership::new(
            None,
            Membership::new(
                vec![BTreeSet::from([1])],
                BTreeMap::from([
                    (
                        1,
                        Node {
                            id: 1,
                            addr_raft: "127.0.0.1:8101".to_owned(),
                            addr_api: "127.0.0.1:8201".to_owned(),
                        },
                    ),
                    (learner.id, learner.clone()),
                ]),
            ),
        ));
        sender.send_replace(metrics);

        assert_eq!(
            snapshot_transport_peer_from_current_membership(&receiver, learner.id)
                .expect("newly committed learner is visible"),
            learner
        );
    }

    #[tokio::test]
    async fn production_transport_client_rejects_oversized_unframed_response_body() {
        let oversized_body = vec![b'x'; SNAPSHOT_TRANSPORT_STATUS_MAX_RESPONSE_BYTES + 1];
        let (address, server) = serve_transport_response_without_length(oversized_body).await;
        let peer = Node {
            id: 2,
            addr_raft: "127.0.0.1:1".to_owned(),
            addr_api: address,
        };
        // `reqwest` here is `rustls-no-provider`; name the provider before
        // building a client. See `http_client::ensure_rustls_crypto_provider`.
        crate::http_client::ensure_rustls_crypto_provider();
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("build test client");
        let error =
            request_snapshot_transport_status_sqlite(&client, "exact-test-secret", false, &peer)
                .await
                .expect_err("oversized body must be rejected before JSON decode");
        server.await.expect("join oversized response server");
        assert!(error.to_string().contains("exceeds the 262144 byte limit"));
    }

    #[test]
    fn shutdown_timeout_leaves_room_after_deliberate_cluster_waits() {
        let deliberate_waits = Duration::from_millis(9_500) + Duration::from_secs(5);
        assert!(
            RAFT_SHUTDOWN_TIMEOUT >= deliberate_waits + Duration::from_secs(10),
            "shutdown must retain time for Raft and durable-writer drains after cluster waits"
        );
    }

    #[test]
    fn local_membership_watch_preserves_commit_boundary_joint_members_and_aba() {
        let mut metrics = RaftMetrics::<u64, Node>::new_initial(1);
        let (sender, receiver) = tokio::sync::watch::channel(metrics.clone());
        let watch = super::LocalDbRaftMetrics { receiver };
        assert!(!watch.membership_snapshot().committed);
        let nodes = BTreeMap::from_iter((1..=4).map(|id| {
            (
                id,
                Node {
                    id,
                    addr_raft: format!("private-raft-{id}"),
                    addr_api: format!("private-api-{id}"),
                },
            )
        }));
        let log = openraft::LogId::new(openraft::CommittedLeaderId::new(2, 1), 7);
        metrics.membership_config = Arc::new(StoredMembership::new(
            Some(log),
            Membership::new(vec![BTreeSet::from([1, 2]), BTreeSet::from([2, 3])], nodes),
        ));
        sender.send_replace(metrics.clone());
        let pending = watch.membership_snapshot();
        assert_eq!(pending.members, BTreeSet::from([1, 2, 3, 4]));
        assert_eq!(pending.voters, BTreeSet::from([1, 2, 3]));
        assert_eq!(pending.membership_log, Some((2, 1, 7)));
        assert!(!pending.committed);
        metrics.last_applied = Some(log);
        sender.send_replace(metrics.clone());
        let committed = watch.membership_snapshot();
        assert!(committed.committed);
        let newer = openraft::LogId::new(openraft::CommittedLeaderId::new(3, 2), 9);
        metrics.membership_config = Arc::new(StoredMembership::new(
            Some(newer),
            metrics.membership_config.membership().clone(),
        ));
        sender.send_replace(metrics.clone());
        let aba = watch.membership_snapshot();
        assert_eq!(aba.members, committed.members);
        assert_ne!(aba.membership_log, committed.membership_log);
        assert!(!aba.committed);
        metrics.last_applied = Some(newer);
        sender.send_replace(metrics.clone());
        assert!(watch.membership_snapshot().committed);
        // The same index from a different leader is not this applied entry.
        metrics.last_applied = Some(openraft::LogId::new(
            openraft::CommittedLeaderId::new(3, 1),
            9,
        ));
        sender.send_replace(metrics);
        assert!(!watch.membership_snapshot().committed);
        drop(sender);
        let closed = watch.membership_snapshot();
        assert!(!closed.running && !closed.committed);
    }

    #[test]
    fn local_watch_accessor_has_no_remote_fallback() {
        let source = include_str!("mgmt.rs");
        let accessor = source
            .split_once("pub fn local_db_raft_metrics")
            .expect("local watch accessor")
            .1
            .split_once("/// Obtain a commit watermark")
            .expect("end of local watch accessor")
            .0;
        assert!(accessor.contains("self.inner.state.as_ref().ok_or_else"));
        assert!(!accessor.contains("build_addr"));
        assert!(!accessor.contains("get_metrics_remote"));
        assert!(!accessor.contains(".await"));
    }

    #[test]
    fn local_applied_mark_accessor_has_no_remote_fallback() {
        let source = include_str!("mgmt.rs");
        let accessor = source
            .split_once("pub fn local_db_applied_mark")
            .expect("applied mark accessor")
            .1
            .split_once("\n    }\n")
            .expect("end of applied mark accessor")
            .0;
        assert!(accessor.contains("self.inner.state.as_ref().ok_or_else"));
        assert!(!accessor.contains("build_addr"));
        assert!(!accessor.contains("get_metrics_remote"));
        assert!(!accessor.contains("send_with_retry"));
        assert!(!accessor.contains(".await"));
    }

    #[tokio::test]
    async fn the_core_stop_names_a_fatal_quit_and_ignores_an_ordinary_stop() {
        use super::{LocalDbCoreStop, LocalDbRaftMetrics};
        use openraft::error::Fatal;
        use openraft::{StorageError, StorageIOError};

        let initial = RaftMetrics::<u64, Node>::new_initial(1);
        let (sender, receiver) = tokio::sync::watch::channel(initial.clone());
        let mut fatal = LocalDbRaftMetrics::from_receiver(receiver.clone());
        let mut ordinary = LocalDbRaftMetrics::from_receiver(receiver);
        let waiting = tokio::spawn(async move { fatal.core_stopped().await });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished(), "a running core has not stopped");
        let mut failed = initial.clone();
        failed.running_state = Err(Fatal::StorageError(StorageError::IO {
            source: StorageIOError::write(&std::io::Error::other("database or disk is full")),
        }));
        sender.send(failed).expect("watch open");
        match waiting.await.expect("waiter") {
            LocalDbCoreStop::Fatal(error) => assert!(error.contains("disk is full"), "{error}"),
            other => panic!("a storage-error quit is fatal, got {other:?}"),
        }

        let mut stopped = initial.clone();
        stopped.running_state = Err(Fatal::Stopped);
        sender.send(stopped).expect("watch open");
        assert_eq!(ordinary.core_stopped().await, LocalDbCoreStop::Stopped);

        let (sender, receiver) = tokio::sync::watch::channel(initial);
        let mut closed = LocalDbRaftMetrics::from_receiver(receiver);
        drop(sender);
        assert!(
            matches!(closed.core_stopped().await, LocalDbCoreStop::Fatal(_)),
            "a core that vanished without a terminal state died"
        );
    }

    #[test]
    fn the_core_fatal_read_matches_the_stop_without_waiting() {
        use super::LocalDbRaftMetrics;
        use openraft::error::Fatal;
        use openraft::{StorageError, StorageIOError};

        let initial = RaftMetrics::<u64, Node>::new_initial(1);
        let (sender, receiver) = tokio::sync::watch::channel(initial.clone());
        let metrics = LocalDbRaftMetrics::from_receiver(receiver);
        assert_eq!(metrics.core_fatal(), None, "a running core has not died");

        let mut stopped = initial.clone();
        stopped.running_state = Err(Fatal::Stopped);
        sender.send(stopped).expect("watch open");
        assert_eq!(metrics.core_fatal(), None, "an ordinary stop is not a death");

        let mut failed = initial.clone();
        failed.running_state = Err(Fatal::StorageError(StorageError::IO {
            source: StorageIOError::write(&std::io::Error::other("database or disk is full")),
        }));
        sender.send(failed).expect("watch open");
        let error = metrics.core_fatal().expect("a storage-error quit is fatal");
        assert!(error.contains("disk is full"), "{error}");

        let (sender, receiver) = tokio::sync::watch::channel(initial);
        let vanished = LocalDbRaftMetrics::from_receiver(receiver);
        drop(sender);
        assert!(
            vanished.core_fatal().is_some(),
            "a core that vanished without a terminal state died"
        );
    }

    #[test]
    fn the_lock_file_is_released_whatever_the_wal_shutdown_returns() {
        let source = include_str!("mgmt.rs")
            .split_once("#[cfg(all(test, feature = \"sqlite\"))]")
            .expect("production code precedes the tests")
            .0;
        let source: String = source.split_whitespace().collect();
        let sites: Vec<&str> = source
            .split("letwal=state.raft_db.shutdown_handle.shutdown().await;")
            .skip(1)
            .collect();
        assert_eq!(sites.len(), 2, "both shutdown paths hold the WAL result");
        for site in sites {
            let writer = site
                .find("WriterRequest::Shutdown(")
                .expect("the SQL writer shutdown follows");
            let wal = site.find("wal?;").expect("the WAL result is returned");
            assert!(
                writer < wal,
                "the lock is released before the WAL error returns"
            );
        }
        assert!(!source.contains("shutdown_handle.shutdown().await?"));
        assert!(
            !source.contains("Thestatemachinewritertoalwaysbelistening")
                && !source.contains("ToalwaysgetananswerfromSQLwriter"),
            "a stopped SQL writer is an error in both shutdowns, not a panic"
        );
    }

    #[test]
    fn local_election_switch_has_no_remote_fallback() {
        let source = include_str!("mgmt.rs");
        let accessor = source
            .split_once("pub fn disable_local_db_elections")
            .expect("local election switch")
            .1
            .split_once("\n    }\n")
            .expect("end of local election switch")
            .0;
        assert!(accessor.contains("self.inner.state.as_ref().ok_or_else"));
        assert!(accessor.contains("raft_db.raft.runtime_config().elect(false)"));
        assert!(!accessor.contains("raft_cache"));
        assert!(!accessor.contains("build_addr"));
        assert!(!accessor.contains("send_with_retry"));
        assert!(!accessor.contains(".await"));
    }

    #[test]
    fn proposal_hold_and_metrics_wait_are_local_only() {
        let source = include_str!("mgmt.rs");
        for signature in [
            "pub async fn hold_local_db_proposals",
            "pub async fn wait_local_db_metrics",
        ] {
            let accessor = source
                .split_once(signature)
                .expect("local accessor")
                .1
                .split_once("\n    }\n")
                .expect("end of local accessor")
                .0;
            assert!(accessor.contains("self.inner.state.as_ref().ok_or_else"));
            assert!(!accessor.contains("build_addr"));
            assert!(!accessor.contains("send_with_retry"));
            assert!(!accessor.contains("sleep"));
        }
    }

    #[test]
    fn quorum_watermark_reuses_the_existing_consistent_query_wire_variant() {
        let source = include_str!("mgmt.rs");
        let accessor = source
            .split_once("async fn db_quorum_watermark_req")
            .expect("quorum watermark request")
            .1
            .split_once("/// Get cluster metrics for the database Raft.")
            .expect("end of quorum watermark request")
            .0;
        assert!(accessor.contains("query_remote_req"));
        assert!(accessor.contains("DB_QUORUM_WATERMARK_MARKER"));
        assert!(!accessor.contains("ApiStreamRequestPayload"));

        let stream = include_str!("../network/api.rs");
        assert!(stream.contains("ApiStreamRequestPayload::QueryConsistent"));
        assert!(!stream.contains("ApiStreamRequestPayload::QuorumWatermark"));
    }

    #[test]
    fn quorum_watermark_row_round_trips_full_u64_values() {
        let expected = super::DbQuorumWatermark {
            term: u64::MAX,
            leader_id: u64::MAX - 1,
            committed_index: u64::MAX - 2,
            local_read_protocol_version: super::DB_LOCAL_READ_PROTOCOL_VERSION,
        };
        let actual = crate::query::rows::RowOwned::from_db_quorum_watermark(expected)
            .into_db_quorum_watermark()
            .expect("watermark row");
        assert_eq!(actual, expected);
    }

    #[test]
    fn old_three_column_watermark_preserves_readiness_but_disables_local_reads() {
        use crate::query::rows::{ColumnOwned, RowOwned, ValueOwned};

        let actual = RowOwned {
            columns: vec![
                ColumnOwned {
                    name: "term".to_owned(),
                    value: ValueOwned::Text("7".to_owned()),
                },
                ColumnOwned {
                    name: "leader_id".to_owned(),
                    value: ValueOwned::Text("2".to_owned()),
                },
                ColumnOwned {
                    name: "committed_index".to_owned(),
                    value: ValueOwned::Text("41".to_owned()),
                },
            ],
        }
        .into_db_quorum_watermark()
        .expect("P3a watermark remains a valid quorum proof");

        assert_eq!(actual.term, 7);
        assert_eq!(actual.leader_id, 2);
        assert_eq!(actual.committed_index, 41);
        assert_eq!(actual.local_read_protocol_version, 0);
    }

    #[test]
    fn malformed_present_local_read_protocol_is_rejected() {
        use crate::query::rows::{ColumnOwned, RowOwned, ValueOwned};

        let error = RowOwned {
            columns: vec![
                ColumnOwned {
                    name: "term".to_owned(),
                    value: ValueOwned::Text("7".to_owned()),
                },
                ColumnOwned {
                    name: "leader_id".to_owned(),
                    value: ValueOwned::Text("2".to_owned()),
                },
                ColumnOwned {
                    name: "committed_index".to_owned(),
                    value: ValueOwned::Text("41".to_owned()),
                },
                ColumnOwned {
                    name: "local_read_protocol_version".to_owned(),
                    value: ValueOwned::Text("not-a-version".to_owned()),
                },
            ],
        }
        .into_db_quorum_watermark()
        .expect_err("a malformed advertised protocol is not an old leader");

        assert!(error
            .to_string()
            .contains("invalid local_read_protocol_version"));
    }

    #[tokio::test]
    async fn remote_shutdown_joins_streams_with_every_endpoint_unavailable() {
        let client = crate::Client::remote(
            vec!["127.0.0.1:0".to_owned()],
            false,
            false,
            "remote-shutdown-test".to_owned(),
            true,
            #[cfg(feature = "cache")]
            Some(crate::config::RateLimitConfig { rps: 0, burst: 0 }),
            Some(crate::config::RateLimitConfig { rps: 0, burst: 0 }),
        )
        .await
        .expect("create remote client");
        let expected_background_tasks = if cfg!(feature = "listen_notify") {
            4
        } else if cfg!(feature = "cache") {
            3
        } else {
            2
        };
        assert_eq!(
            client
                .inner
                .background_handles
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .len(),
            expected_background_tasks
        );

        // Let the ticker consume its immediate first tick, then queue both a
        // stream request and rate waiters so shutdown must resolve them.
        tokio::time::sleep(Duration::from_millis(20)).await;
        let operation_client = client.clone();
        let operation = tokio::spawn(async move { operation_client.db_quorum_watermark().await });
        let db_rate_client = client.clone();
        let db_rate = tokio::spawn(async move { db_rate_client.rate_limit_db().await });
        #[cfg(feature = "cache")]
        let cache_rate_client = client.clone();
        #[cfg(feature = "cache")]
        let cache_rate = tokio::spawn(async move { cache_rate_client.rate_limit_cache().await });
        tokio::task::yield_now().await;

        tokio::time::timeout(Duration::from_secs(1), client.shutdown())
            .await
            .expect("remote shutdown deadline")
            .expect("remote shutdown");
        assert!(operation
            .await
            .expect("stream operation did not panic")
            .is_err());
        assert!(db_rate
            .await
            .expect("DB rate waiter did not panic")
            .is_err());
        #[cfg(feature = "cache")]
        assert!(cache_rate
            .await
            .expect("cache rate waiter did not panic")
            .is_err());
        assert!(*client.inner.stream_shutdown.borrow());
        assert!(client
            .inner
            .background_handles
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty());
    }
}
