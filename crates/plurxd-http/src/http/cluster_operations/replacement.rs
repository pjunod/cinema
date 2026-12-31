//! May this node's server process be replaced now?
//!
//! A deploy that replaces the server on one host (`make docker-up`) asks its
//! own running server first. The answer comes from the same replicated claim
//! and fresh peer observations as a restart preparation, with a verdict about
//! *this* node: the rollout verdict names one candidate for the whole cluster
//! and never the leader, so it cannot answer for the host being deployed.
//!
//! The question arrives on a Unix socket only this server's own user can open.
//! That user already holds the node's cluster credentials, so no admin token
//! is involved.

use std::collections::BTreeSet;
use std::time::Duration;

use plurx_core::cluster::membership_types::MembershipStatus;
use serde::{Deserialize, Serialize};

use super::{
    acquire_planned_outage_preflight, blocker, cancel_restart_owned, collect_current_aggregate,
    release_current_restart_with_retry, run_serialized_planned_outage_task, wal_is_healthy,
    ApiError, ClusterNodeObservation, ClusterOperationsAggregate, ObservationState,
    PlannedOutageOperation, RolloutFinding,
};
use crate::state::AppState;

/// Covers the gap between the answer and the old process starting to stop.
/// From there its own drain keeps it fenced, and once it is gone the other
/// voters no longer observe it.
const ADMISSION_WINDOW: Duration = Duration::from_secs(120);
/// The claim needs a quorum. Without one it must become an answer, not a wait.
const CLAIM_TIMEOUT: Duration = Duration::from_secs(15);
const RELEASE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ReplacementAnswer {
    pub admitted: bool,
    /// One plain sentence per line, for the person running the deploy.
    pub reasons: Vec<String>,
}

impl ReplacementAnswer {
    fn admitted(reason: impl Into<String>) -> Self {
        Self {
            admitted: true,
            reasons: vec![reason.into()],
        }
    }

    fn refused(reasons: Vec<String>) -> Self {
        Self {
            admitted: false,
            reasons,
        }
    }
}

/// What forbids stopping `target` now. Only the *other* voters can: the
/// target's own health is never a reason, because replacing a broken server is
/// how it is fixed.
pub(super) fn replacement_blockers(
    membership: &MembershipStatus,
    observations: &[ClusterNodeObservation],
    target: &str,
) -> Vec<RolloutFinding> {
    let mut blockers = Vec::new();
    for row in observations {
        let node = Some(row.membership.node_id.as_str());
        if row.membership.removal_pending {
            blocker(
                &mut blockers,
                "membership_lifecycle_pending",
                "is still being removed from the cluster",
                node,
            );
        }
        if row.membership.maintenance && row.membership.node_id != target {
            blocker(
                &mut blockers,
                "maintenance_already_active",
                "is in maintenance",
                node,
            );
        }
    }
    let others = observations
        .iter()
        .filter(|row| row.membership.is_voter && row.membership.node_id != target)
        .collect::<Vec<_>>();
    let mut terms = BTreeSet::new();
    let mut leaders = BTreeSet::new();
    let mut agreed = true;
    for row in &others {
        let node = Some(row.membership.node_id.as_str());
        let Some(status) = row
            .status
            .as_ref()
            .filter(|status| row.observation == ObservationState::Answered && status.process.live)
        else {
            blocker(
                &mut blockers,
                "voter_not_observed",
                "is not answering",
                node,
            );
            continue;
        };
        if !status.serving.ready {
            blocker(&mut blockers, "voter_not_ready", "is not ready", node);
        }
        if status.media.new_admissions_blocked {
            blocker(
                &mut blockers,
                "restart_preparation_active",
                "is being restarted",
                node,
            );
        }
        if !status.raft.sample_valid
            || !status.raft.watermark_valid
            || status.raft.apply_lag_entries != Some(0)
        {
            blocker(
                &mut blockers,
                "apply_lag_not_zero",
                "has not caught up with the cluster database",
                node,
            );
        }
        if !wal_is_healthy(&status.wal) {
            blocker(
                &mut blockers,
                "wal_not_healthy",
                "reports a problem with its database log",
                node,
            );
        }
        if status.protocol_min > membership.protocol.active_min
            || status.protocol_max < membership.protocol.active_max
        {
            blocker(
                &mut blockers,
                "protocol_incompatible",
                "runs a build that does not support the cluster's current protocol",
                node,
            );
        }
        match (status.raft.current_term, status.raft.leader_id) {
            (Some(term), Some(leader)) => {
                terms.insert(term);
                leaders.insert(leader);
            }
            _ => agreed = false,
        }
    }
    if !agreed || terms.len() > 1 || leaders.len() > 1 {
        blocker(
            &mut blockers,
            "leader_term_disagreement",
            "the other voters do not agree on a leader",
            None,
        );
    }
    blockers
}

fn describe(evidence: &ClusterOperationsAggregate, blockers: &[RolloutFinding]) -> Vec<String> {
    blockers
        .iter()
        .map(|finding| {
            let Some(node_id) = &finding.node_id else {
                return format!("{}.", finding.message);
            };
            let name = evidence
                .membership
                .nodes
                .iter()
                .find(|node| &node.node_id == node_id)
                .map_or(node_id.as_str(), |node| node.hostname.as_str());
            format!("{name} {}.", finding.message)
        })
        .collect()
}

/// On success this node holds the cluster's one planned-outage claim and
/// refuses new media work, so no second voter is admitted beside it.
pub(crate) async fn admit(state: &AppState) -> ReplacementAnswer {
    let operations = state.cluster.operations();
    if !operations.clustered() {
        return ReplacementAnswer::admitted("This server is not part of a cluster.");
    }
    let membership = match tokio::time::timeout(CLAIM_TIMEOUT, operations.topology()).await {
        Ok(Ok(membership)) => membership,
        Ok(Err(error)) => {
            return ReplacementAnswer::refused(vec![format!(
                "This server cannot read the cluster's member list: {error}."
            )])
        }
        Err(_) => {
            return ReplacementAnswer::refused(vec![
                "Reading the cluster's member list timed out.".into()
            ])
        }
    };
    let votes = |node_id: &str| {
        membership
            .nodes
            .iter()
            .any(|node| node.is_voter && node.node_id == node_id)
    };
    if membership
        .nodes
        .iter()
        .any(|node| node.node_id == state.node_id)
    {
        if !votes(&state.node_id) {
            return ReplacementAnswer::admitted("This server has no vote in the cluster.");
        }
        if membership.nodes.iter().filter(|node| node.is_voter).count() == 1 {
            return ReplacementAnswer::admitted("This server is the cluster's only voter.");
        }
    }
    let owned = state.clone();
    let answer =
        run_serialized_planned_outage_task(
            &operations,
            async move { Ok(admit_voter(&owned).await) },
        )
        .await;
    answer.unwrap_or_else(|error| ReplacementAnswer::refused(vec![error.refusal_text()]))
}

async fn admit_voter(state: &AppState) -> ReplacementAnswer {
    let operations = state.cluster.operations();
    // This node is already prepared: by an operator's `cluster prepare-restart`
    // or an earlier deploy. How long that lasts is unknown here and may be
    // seconds, so a deploy that may go ahead takes it over with a whole window
    // of its own. A refusal leaves it as it was.
    let started = tokio::time::Instant::now();
    let prepared = operations
        .current_outage()
        .await
        .is_some_and(|token| token.is_restart());
    if prepared {
        let answer = match collect_current_aggregate(state).await {
            Ok(evidence) => answer_from(&evidence, &state.node_id),
            Err(error) => ReplacementAnswer::refused(vec![error.refusal_text()]),
        };
        if !answer.admitted {
            return answer;
        }
        if let Err(error) = cancel_restart_owned(state, &state.node_id).await {
            return ReplacementAnswer::refused(vec![error.refusal_text()]);
        }
        if started.elapsed() > CLAIM_TIMEOUT {
            // Whoever asked may have given up. Reserve nothing for nobody.
            return ReplacementAnswer::refused(vec![
                "The cluster took too long to renew this server's restart reservation.".into(),
            ]);
        }
    }
    let claimed = tokio::time::timeout(
        CLAIM_TIMEOUT,
        acquire_planned_outage_preflight(
            state,
            &state.node_id,
            ADMISSION_WINDOW,
            PlannedOutageOperation::Restart,
        ),
    )
    .await;
    let (mut lease, evidence) = match claimed {
        Ok(Ok(claimed)) => claimed,
        Ok(Err(error)) => return unclaimed(state, error.refusal_text()).await,
        Err(_) => {
            return unclaimed(
                state,
                "The cluster did not reserve a restart in time. It may have lost its quorum."
                    .into(),
            )
            .await
        }
    };
    let answer = answer_from(&evidence, &state.node_id);
    if !answer.admitted {
        let _ = tokio::time::timeout(RELEASE_TIMEOUT, lease.release()).await;
        return answer;
    }
    let fence = match lease.claim().preparation_expiry_unix_ms(ADMISSION_WINDOW) {
        Some(expiry) => operations.prepare_restart_fence(expiry).await,
        None => None,
    };
    let Some(fence) = fence else {
        let _ = tokio::time::timeout(RELEASE_TIMEOUT, lease.release()).await;
        return ReplacementAnswer::refused(vec![
            "Another restart or maintenance operation on this server is still finishing.".into(),
        ]);
    };
    lease.arm_local_fence(fence);
    lease.disarm();
    answer
}

fn answer_from(evidence: &ClusterOperationsAggregate, node_id: &str) -> ReplacementAnswer {
    let blockers = replacement_blockers(&evidence.membership, &evidence.nodes, node_id);
    if blockers.is_empty() {
        ReplacementAnswer::admitted("Every other voter is ready.")
    } else {
        ReplacementAnswer::refused(describe(evidence, &blockers))
    }
}

/// The claim failed. Name the voters that explain it when they can be seen.
async fn unclaimed(state: &AppState, refusal: String) -> ReplacementAnswer {
    let mut reasons = vec![refusal];
    if let Ok(evidence) = collect_current_aggregate(state).await {
        let blockers = replacement_blockers(&evidence.membership, &evidence.nodes, &state.node_id);
        reasons.extend(describe(&evidence, &blockers));
    }
    ReplacementAnswer::refused(reasons)
}

/// Give back an admission whose deploy changed nothing.
pub(crate) async fn release(state: &AppState) -> ReplacementAnswer {
    let operations = state.cluster.operations();
    if !operations.clustered() {
        return ReplacementAnswer::admitted("This server is not part of a cluster.");
    }
    let owned = state.clone();
    let released: Result<_, ApiError> =
        run_serialized_planned_outage_task(&operations, async move {
            cancel_restart_owned(&owned, &owned.node_id).await
        })
        .await;
    match released {
        Ok(_) => ReplacementAnswer::admitted("The restart reservation is released."),
        Err(error) => ReplacementAnswer::refused(vec![error.refusal_text()]),
    }
}

/// A restart claim outlives the process that took it. Once this node is back
/// and ready, the restart it covered is over, and keeping the claim until it
/// expires would refuse the next host although every voter is healthy.
pub(crate) async fn end_finished_restart(
    state: AppState,
    stop: tokio_util::sync::CancellationToken,
) {
    let operations = state.cluster.operations();
    if !operations.clustered() {
        return;
    }
    while !state.cluster.ready() {
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
    let _operation = operations.claim_outage_cleanup().await;
    if operations.current_outage().await.is_some() {
        // This process has already prepared a restart of its own.
        return;
    }
    if let Err(error) =
        release_current_restart_with_retry(&operations, &state.node_id, &state.shutdown).await
    {
        tracing::warn!(
            ?error,
            "the restart reservation this server came back from stays until it expires"
        );
    }
}

#[cfg(unix)]
pub mod socket {
    //! One request line in, one JSON answer line out.

    use std::future::Future;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use anyhow::{ensure, Context};
    use sha2::{Digest, Sha256};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{UnixListener, UnixStream};
    use tokio_util::sync::CancellationToken;

    use super::ReplacementAnswer;
    use crate::state::AppState;

    /// Longer than every bound inside an admission together.
    const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);
    const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
    const MAX_LINE_BYTES: u64 = 64 * 1024;

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub enum Request {
        Admit,
        Release,
    }

    impl Request {
        fn word(self) -> &'static str {
            match self {
                Self::Admit => "admit",
                Self::Release => "release",
            }
        }
    }

    fn uid() -> u32 {
        // SAFETY: geteuid has no preconditions and changes no state.
        unsafe { libc::geteuid() }
    }

    /// Private to this user and this data directory. Not inside the data
    /// directory: that is often a bind mount, and some hosts cannot place a
    /// socket on one.
    fn directory(data_dir: &Path) -> PathBuf {
        let data_dir = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
        let digest = Sha256::digest(data_dir.as_os_str().as_encoded_bytes());
        std::env::temp_dir().join(format!("plurxd-{}-{}", uid(), hex::encode(&digest[..8])))
    }

    fn require_private(directory: &Path) -> anyhow::Result<()> {
        let metadata = std::fs::symlink_metadata(directory)?;
        ensure!(
            metadata.is_dir() && metadata.uid() == uid() && metadata.mode() & 0o077 == 0,
            "{} is not a directory private to this user",
            directory.display()
        );
        Ok(())
    }

    fn bind(directory: &Path) -> anyhow::Result<UnixListener> {
        match std::fs::DirBuilder::new().mode(0o700).create(directory) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(error).with_context(|| format!("creating {}", directory.display()))
            }
        }
        require_private(directory)?;
        let path = directory.join("replacement.sock");
        // The data directory's lock already proves no other server owns this
        // name, so a leftover is from a process that is gone.
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("removing {}", path.display()))
            }
        }
        UnixListener::bind(&path).with_context(|| format!("binding {}", path.display()))
    }

    /// Never fails the caller: a server that cannot offer this still serves.
    pub(crate) fn start(state: AppState, data_dir: &Path, stop: CancellationToken) {
        let listener = match bind(&directory(data_dir)) {
            Ok(listener) => listener,
            Err(error) => {
                tracing::warn!(
                    error = format!("{error:#}"),
                    "deploys on this host cannot ask whether the server may be replaced"
                );
                return;
            }
        };
        tokio::spawn(serve(listener, stop, move |request| {
            let state = state.clone();
            async move {
                let answer = match request {
                    Request::Admit => super::admit(&state).await,
                    Request::Release => super::release(&state).await,
                };
                tracing::info!(
                    request = request.word(),
                    admitted = answer.admitted,
                    reasons = answer.reasons.join(" "),
                    "answered a deploy on this host"
                );
                answer
            }
        }));
    }

    async fn serve<Answer, Answering>(
        listener: UnixListener,
        stop: CancellationToken,
        answer: Answer,
    ) where
        Answer: Fn(Request) -> Answering + Clone + Send + 'static,
        Answering: Future<Output = ReplacementAnswer> + Send + 'static,
    {
        loop {
            let accepted = tokio::select! {
                biased;
                () = stop.cancelled() => return,
                accepted = listener.accept() => accepted,
            };
            let stream = match accepted {
                Ok((stream, _)) => stream,
                Err(error) => {
                    tracing::warn!(%error, "replacement socket accept failed");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
            };
            let answer = answer.clone();
            tokio::spawn(async move {
                if let Err(error) = answer_one(stream, answer).await {
                    tracing::debug!(%error, "replacement request ended without an answer");
                }
            });
        }
    }

    async fn answer_one<Answer, Answering>(
        mut stream: UnixStream,
        answer: Answer,
    ) -> anyhow::Result<()>
    where
        Answer: Fn(Request) -> Answering,
        Answering: Future<Output = ReplacementAnswer>,
    {
        let peer = stream.peer_cred()?.uid();
        ensure!(peer == uid() || peer == 0, "uid {peer} may not ask");
        let mut line = String::new();
        {
            let mut request = BufReader::new((&mut stream).take(64));
            tokio::time::timeout(REQUEST_TIMEOUT, request.read_line(&mut line)).await??;
        }
        let request = match line.trim_end() {
            "admit" => Request::Admit,
            "release" => Request::Release,
            other => anyhow::bail!("unknown request {other:?}"),
        };
        let mut body = serde_json::to_vec(&answer(request).await)?;
        body.push(b'\n');
        stream.write_all(&body).await?;
        Ok(())
    }

    /// `Ok(None)`: no server is listening. Any other failure to get an answer
    /// is an error, never permission.
    pub async fn ask(
        data_dir: &Path,
        request: Request,
    ) -> anyhow::Result<Option<ReplacementAnswer>> {
        ask_in(&directory(data_dir), request).await
    }

    async fn ask_in(
        directory: &Path,
        request: Request,
    ) -> anyhow::Result<Option<ReplacementAnswer>> {
        match std::fs::symlink_metadata(directory) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            _ => require_private(directory)?,
        }
        let mut stream = match UnixStream::connect(directory.join("replacement.sock")).await {
            Ok(stream) => stream,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) =>
            {
                return Ok(None)
            }
            Err(error) => return Err(error).context("connecting to the running server"),
        };
        tokio::time::timeout(ANSWER_TIMEOUT, async {
            stream
                .write_all(format!("{}\n", request.word()).as_bytes())
                .await?;
            let mut body = String::new();
            BufReader::new(stream.take(MAX_LINE_BYTES))
                .read_line(&mut body)
                .await?;
            serde_json::from_str(&body)
                .map(Some)
                .context("the running server gave no usable answer")
        })
        .await
        .context("the running server did not answer in time")?
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[tokio::test]
        async fn an_answer_crosses_the_socket_and_silence_is_never_permission() {
            let root = crate::test_tempdir().expect("socket root");
            let directory = root.path().join("s");
            assert_eq!(
                ask_in(&directory, Request::Admit).await.expect("no server"),
                None
            );

            let stop = CancellationToken::new();
            let served = tokio::spawn(serve(
                bind(&directory).expect("bind"),
                stop.clone(),
                |request| async move {
                    ReplacementAnswer {
                        admitted: request == Request::Release,
                        reasons: vec![request.word().into()],
                    }
                },
            ));
            for (request, admitted) in [(Request::Admit, false), (Request::Release, true)] {
                let answer = ask_in(&directory, request)
                    .await
                    .expect("answer")
                    .expect("server listening");
                assert_eq!(answer.admitted, admitted);
                assert_eq!(answer.reasons, [request.word()]);
            }
            stop.cancel();
            served.await.expect("socket server");
            // The name outlives the process; nobody answers it.
            assert_eq!(
                ask_in(&directory, Request::Admit).await.expect("stale"),
                None
            );
            // A restarted server takes the leftover name over.
            let listener = bind(&directory).expect("rebind");
            let hang_up = tokio::spawn(async move { drop(listener.accept().await) });
            assert!(ask_in(&directory, Request::Admit).await.is_err());
            hang_up.await.expect("hang up");
        }

        #[tokio::test]
        async fn a_directory_others_can_enter_is_refused_by_both_ends() {
            use std::os::unix::fs::PermissionsExt;
            let root = crate::test_tempdir().expect("socket root");
            let directory = root.path().join("s");
            std::fs::create_dir(&directory).expect("directory");
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o755))
                .expect("mode");
            assert!(bind(&directory).is_err());
            assert!(ask_in(&directory, Request::Admit).await.is_err());
        }
    }
}
