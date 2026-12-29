//! Loopback-only native operation routes and their original outage lease.
use std::sync::Arc;
use std::time::Duration;

use axum::{
    extract::{DefaultBodyLimit, Extension, FromRequestParts, State},
    http::{Request, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use plurx_core::cluster::{
    membership_types::MembershipStatus,
    replication_status::{ReplicationBackend, ReplicationHealth},
};
use plurx_desktop_control::protocol::{
    ChildrenReapedV1, DaemonIdentityV1, Operation, ShutdownCommitRequestV1, ShutdownCommittedV1,
    ShutdownPrepareRequestV1, ShutdownPreparedV1, ShutdownStatusV1,
};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use super::cluster_operations::{
    self, LocalMediaSessions, PlannedOutageLeaseGuard, PlannedOutageOperation, RolloutVerdict,
};
use crate::{
    desktop_control::{
        process_generation, random_capability, DesktopServer, NativeDesktopControl, Peer,
    },
    http::error::ApiError,
    serving_fence::{
        OwnedWorkInventory, OwnedWorkUnknown, PlannedOutageFenceToken, RestartDrainStatus,
    },
    state::AppState,
};
use plurxd_cluster::cluster::NativeDesktopOutage;

const PREPARATION_MS: u64 = 60_000;
const UPGRADE_DRAIN: Duration = Duration::from_secs(30);
const OUTAGE_RELEASE_WAIT: Duration = Duration::from_secs(2);
const OUTAGE_PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long an explicit Stop or Restart waits for the native inventory.
const NATIVE_OUTAGE_INVENTORY_TIMEOUT: Duration = Duration::from_secs(2);
/// How long commitment does. It outlasts a write that spends SQLite's whole
/// 5 s busy timeout, and stays well inside the controller's response timeout.
const NATIVE_COMMIT_INVENTORY_TIMEOUT: Duration = Duration::from_secs(15);
const UPGRADE_DRAIN_POLL: Duration = Duration::from_millis(200);

pub struct DesktopControl {
    native: NativeDesktopControl,
    operation: tokio::sync::Mutex<Option<Preparation>>,
}

enum ShutdownOwner {
    Native(NativeDesktopOutage),
    Replicated(Box<PlannedOutageLeaseGuard>),
}

impl ShutdownOwner {
    async fn adaptive_inventory_is_clear(
        &self,
        state: &AppState,
        token: PlannedOutageFenceToken,
        native_timeout: Duration,
    ) -> Result<(), ApiError> {
        let native = match self {
            Self::Native(native) => native,
            Self::Replicated(lease) => {
                return cluster_operations::require_adaptive_outage_zero(
                    state,
                    lease.claim(),
                    token,
                )
                .await;
            }
        };
        let operations = state.cluster.operations();
        let expired = || {
            ApiError::typed(
                StatusCode::CONFLICT,
                "restart_preparation_expired",
                "The exact native shutdown preparation is no longer current. Prepare again.",
            )
        };
        if !operations.outage_is_current(token).await
            || !operations
                .native_desktop_outage()
                .is_some_and(|current| current.boot_id() == native.boot_id())
        {
            return Err(expired());
        }
        cluster_operations::close_ownerless_adaptive_attempts(state).await;
        let clear = tokio::time::timeout(
            native_timeout,
            native.adaptive_inventory_is_empty(&state.node_id),
        )
        .await
        .map_err(|_| {
            tracing::warn!(
                timeout = ?native_timeout,
                "the native adaptive cleanup inventory timed out behind other database work"
            );
        })
        .and_then(|read| {
            read.map_err(|error| {
                tracing::warn!(%error, "the native adaptive cleanup inventory could not be read");
            })
        })
        .map_err(|()| {
            ApiError::typed(
                StatusCode::SERVICE_UNAVAILABLE,
                "adaptive_outage_inventory_unavailable",
                "The native adaptive cleanup inventory could not be verified. Prepare again.",
            )
        })?;
        if !operations.outage_is_current(token).await {
            return Err(expired());
        }
        if !clear {
            return Err(ApiError::typed(
                StatusCode::CONFLICT,
                "adaptive_outage_cleanup_pending",
                "Adaptive attempts retain durable cleanup debt. Wait for their original owners to close them.",
            ));
        }
        Ok(())
    }
}

struct Preparation {
    operation_id: String,
    generation: String,
    capability: String,
    expires: u64,
    token: PlannedOutageFenceToken,
    owner: Option<ShutdownOwner>,
    committed: bool,
    _background_pause_expiry: Option<tokio_util::sync::DropGuard>,
    // A preparation can only be exercised by its original OS process. Saved
    // admin tokens or a disclosed capability alone do not transfer ownership.
    peer: Peer,
}

impl DesktopControl {
    pub fn from_environment() -> anyhow::Result<Option<Arc<Self>>> {
        Ok(NativeDesktopControl::from_environment()?.map(|native| {
            Arc::new(Self {
                native,
                operation: tokio::sync::Mutex::new(None),
            })
        }))
    }

    pub async fn is_committed(&self) -> bool {
        self.operation
            .lock()
            .await
            .as_ref()
            .is_some_and(|operation| operation.committed)
    }

    pub(crate) fn record_http_drain(&self, clean: bool) {
        self.native.record_http_drain(clean);
    }

    pub(crate) fn record_auxiliary_failure(&self) {
        self.native.record_auxiliary_failure();
    }

    pub async fn finish(
        &self,
        store_closed: bool,
        children: ChildrenReapedV1,
    ) -> anyhow::Result<()> {
        let operation = self.operation.lock().await;
        let Some(prepared) = operation.as_ref().filter(|prepared| prepared.committed) else {
            return Ok(());
        };
        self.native.finish(
            &prepared.operation_id,
            &prepared.generation,
            store_closed,
            children,
        )
    }

    pub(crate) async fn serve(
        self: &Arc<Self>,
        state: AppState,
        browser_origin: String,
    ) -> anyhow::Result<DesktopServer> {
        self.native
            .serve(async move {
                let daemon_identity = DaemonIdentityV1 {
                    schema_version: 1,
                    installation_id: self.native.installation_id.clone(),
                    process: self.native.process.clone(),
                    node_id: state.node_id.clone(),
                    instance_id: state.store.instance_id().await?,
                    version: crate::version::SEMVER.into(),
                    build: crate::version::SOURCE_COMMIT.into(),
                    browser_origin,
                    supervisor: self.native.supervisor.clone(),
                    ready: state.cluster.operations().ready(),
                };
                let context = Arc::new(ContextState {
                    control: Arc::clone(self),
                    identity: daemon_identity,
                });
                let mutations = Router::new()
                    .route("/local/v1/shutdown/prepare", post(prepare))
                    .route("/local/v1/shutdown/commit", post(commit))
                    .route("/local/v1/shutdown/cancel", post(cancel))
                    .route_layer(middleware::from_fn_with_state(state.clone(), authorize));
                let app = Router::new()
                    .merge(mutations)
                    .route("/local/v1/identity", get(identity))
                    .route("/local/v1/shutdown/status", get(status))
                    .merge(super::desktop_auth_router())
                    .layer(Extension(context))
                    .layer(DefaultBodyLimit::max(16 * 1024))
                    .with_state(state);
                Ok(app)
            })
            .await
    }
}

#[derive(Clone)]
struct ContextState {
    control: Arc<DesktopControl>,
    identity: DaemonIdentityV1,
}
type LocalResult<T> = Result<Json<T>, LocalError>;
struct LocalError(StatusCode, &'static str, String);
impl LocalError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self(status, code, message.into())
    }
}
impl IntoResponse for LocalError {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(serde_json::json!({"code":self.1,"message":self.2,"retryable":false})),
        )
            .into_response()
    }
}
fn unsafe_shutdown(message: impl Into<String>) -> LocalError {
    LocalError::new(StatusCode::CONFLICT, "unsafe_shutdown", message)
}
fn invalid(message: &'static str) -> LocalError {
    LocalError::new(StatusCode::BAD_REQUEST, "invalid_request", message)
}
fn binding(control: &DesktopControl, peer: &Peer, nonce: &str) -> Result<(), LocalError> {
    if !peer.current()
        || nonce != control.native.process.nonce
        || process_generation(control.native.process.pid).ok().as_ref()
            != Some(&control.native.process.start_generation)
    {
        return Err(LocalError::new(
            StatusCode::CONFLICT,
            "identity_mismatch",
            "the connected process generation changed; repeat peer verification",
        ));
    }
    Ok(())
}
async fn authorize(
    State(state): State<AppState>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let Some(peer) = request.extensions().get::<Peer>().cloned() else {
        return LocalError::new(
            StatusCode::FORBIDDEN,
            "authorization_denied",
            "missing kernel peer identity",
        )
        .into_response();
    };
    let Some(context) = request.extensions().get::<Arc<ContextState>>().cloned() else {
        return LocalError::new(
            StatusCode::FORBIDDEN,
            "authorization_denied",
            "missing local context",
        )
        .into_response();
    };
    if !peer.current() {
        return LocalError::new(
            StatusCode::CONFLICT,
            "identity_mismatch",
            "peer process generation changed",
        )
        .into_response();
    }
    if peer.native_owner(context.control.native.process.uid) {
        return next.run(request).await;
    }
    let (mut parts, body) = request.into_parts();
    if let Err(error) = super::extract::AdminUser::from_request_parts(&mut parts, &state).await {
        return error.into_response();
    }
    next.run(Request::from_parts(parts, body)).await
}
async fn identity(
    State(state): State<AppState>,
    Extension(context): Extension<Arc<ContextState>>,
) -> Json<DaemonIdentityV1> {
    let mut identity = context.identity.clone();
    identity.ready = state.cluster.operations().ready();
    Json(identity)
}
async fn status(Extension(context): Extension<Arc<ContextState>>) -> LocalResult<ShutdownStatusV1> {
    let operation = context.control.operation.try_lock().map_err(|_| {
        LocalError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "busy",
            "a native lifecycle operation is being observed; retry shortly",
        )
    })?;
    let active = operation
        .as_ref()
        .filter(|prepared| prepared.committed || prepared.expires > unix_ms());
    Ok(Json(ShutdownStatusV1 {
        schema_version: 1,
        operation_id: active.map(|p| p.operation_id.clone()),
        phase: active
            .map_or(
                "idle",
                |p| if p.committed { "committed" } else { "prepared" },
            )
            .into(),
        generation: active.map(|p| p.generation.clone()),
    }))
}

async fn prepare(
    State(state): State<AppState>,
    Extension(context): Extension<Arc<ContextState>>,
    Extension(peer): Extension<Peer>,
    request: Result<Json<ShutdownPrepareRequestV1>, axum::extract::rejection::JsonRejection>,
) -> LocalResult<ShutdownPreparedV1> {
    let Json(request) = request.map_err(|_| invalid("invalid shutdown preparation JSON"))?;
    let operation_guard = state
        .cluster
        .operations()
        .claim_outage_operation()
        .map_err(|_| unsafe_shutdown("another planned outage operation is resolving"))?;
    tokio::spawn(async move {
        let _operation_guard = operation_guard;
        prepare_owned(state, context, peer, request).await
    })
    .await
    .map_err(|_| unsafe_shutdown("native preparation owner failed"))?
}
async fn prepare_owned(
    state: AppState,
    context: Arc<ContextState>,
    peer: Peer,
    request: ShutdownPrepareRequestV1,
) -> LocalResult<ShutdownPreparedV1> {
    let control = &context.control;
    binding(control, &peer, &request.process_nonce)?;
    if request.schema_version != 1
        || uuid::Uuid::parse_str(&request.operation_id).is_err()
        || !request.confirm_interruption
    {
        return Err(invalid(
            "operation UUID, protocol version and interruption confirmation are required",
        ));
    }
    if !matches!(
        request.operation,
        Operation::Stop | Operation::Restart | Operation::Upgrade
    ) || (request.operation == Operation::Upgrade
        && request
            .target_version
            .as_ref()
            .is_none_or(|v| v.is_empty() || v.len() > 80))
    {
        return Err(invalid("invalid shutdown operation or upgrade target"));
    }
    let mut operation = control.operation.lock().await;
    if operation
        .as_ref()
        .is_some_and(|p| p.committed || p.expires > unix_ms())
    {
        return Err(LocalError::new(
            StatusCode::CONFLICT,
            "busy",
            "a native shutdown operation already owns this process",
        ));
    }
    if let Some(old) = operation.take() {
        if let Some(ShutdownOwner::Replicated(lease)) = old.owner {
            if tokio::time::timeout(OUTAGE_RELEASE_WAIT, lease.release())
                .await
                .is_err()
            {
                return Err(unsafe_shutdown(
                    "The cluster is still releasing the previous restart reservation.",
                ));
            }
        } else {
            state
                .cluster
                .operations()
                .cancel_outage_fence(old.token, 0)
                .await;
        }
    }
    if !state.cluster.operations().ready() {
        return Err(unsafe_shutdown(
            "local serving authority is unavailable; use administrator maintenance",
        ));
    }
    let native = state.cluster.operations().native_desktop_outage();
    if native.is_none() {
        current_topology(&state).await?;
    }
    let upgrading = request.operation == Operation::Upgrade;
    if !upgrading {
        let (active, owned, drain) =
            cluster_operations::local_media_drain_snapshot_with_sessions(&state).await;
        if !drain.drained {
            return Err(drain_blocker(active, owned, drain));
        }
    }
    let uninitialized = state
        .store
        .count_users()
        .await
        .map_err(|_| unsafe_shutdown("cannot verify first-run setup state"))?
        == 0;
    if uninitialized && !peer.native_owner(control.native.process.uid) {
        return Err(LocalError::new(
            StatusCode::FORBIDDEN,
            "authorization_denied",
            "first-run shutdown requires verified native-owner authority",
        ));
    }
    let (mut owner, expires, generation) = if let Some(native) = native {
        let generation = format!("native:{}", native.boot_id());
        (
            ShutdownOwner::Native(native),
            unix_ms().saturating_add(PREPARATION_MS),
            generation,
        )
    } else {
        let (lease, evidence) = tokio::time::timeout(
            OUTAGE_PREFLIGHT_TIMEOUT,
            cluster_operations::acquire_planned_outage_preflight(
                &state,
                &state.node_id,
                Duration::from_millis(PREPARATION_MS),
                PlannedOutageOperation::Restart,
            ),
        )
        .await
        .map_err(|_| unsafe_shutdown("Timed out reserving a restart window with the cluster."))?
        .map_err(|error| unsafe_shutdown(error.refusal_text()))?;
        let prospective = upgrading
            .then(|| cluster_operations::desktop_upgrade_preflight(&evidence, &state.node_id));
        check_topology(
            &evidence.membership,
            prospective.as_ref().unwrap_or(&evidence.verdict),
            &state.node_id,
        )?;
        let expires = unix_ms().saturating_add(PREPARATION_MS).min(
            lease
                .claim()
                .preparation_expiry_unix_ms(Duration::from_millis(PREPARATION_MS))
                .unwrap_or(0),
        );
        (
            ShutdownOwner::Replicated(Box::new(lease)),
            expires,
            topology_generation(&evidence.membership),
        )
    };
    let Some(token) = state
        .cluster
        .operations()
        .prepare_desktop_fence(expires)
        .await
    else {
        return Err(unsafe_shutdown(
            "another local planned outage already owns admissions",
        ));
    };
    if let ShutdownOwner::Replicated(lease) = &mut owner {
        lease.arm_local_fence(token);
    }
    let background_pause = upgrading.then(|| state.transcode.pause_background_for_upgrade());
    if upgrading {
        tracing::info!(
            operation_id = %request.operation_id,
            version = ?request.target_version,
            "Upgrade requested. Pausing background work and waiting for active work to finish."
        );
    }
    let remaining = Duration::from_millis(expires.saturating_sub(unix_ms()));
    let drain_budget = if upgrading {
        UPGRADE_DRAIN.min(remaining.saturating_sub(Duration::from_secs(10)))
    } else {
        Duration::from_secs(3)
    };
    let result = async {
        if drain_budget.is_zero() {
            return Err(unsafe_shutdown(
                "The shutdown preparation expired before there was time to drain the server.",
            ));
        }
        wait_for_desktop_drain(&state, &owner, token, drain_budget, upgrading).await?;
        if upgrading && matches!(&owner, ShutdownOwner::Replicated(_)) {
            let fresh = cluster_operations::recheck_desktop_preparation(&state, token)
                .await
                .map_err(|error| unsafe_shutdown(error.refusal_text()))?;
            check_topology(&fresh.membership, &fresh.verdict, &state.node_id)?;
            return Ok(topology_generation(&fresh.membership));
        }
        Ok(generation)
    }
    .await;
    let generation = match result {
        Ok(generation) => generation,
        Err(error) => {
            if matches!(&owner, ShutdownOwner::Native(_)) {
                state
                    .cluster
                    .operations()
                    .cancel_outage_fence(token, 0)
                    .await;
            }
            return Err(error);
        }
    };
    let capability = random_capability();
    let response = ShutdownPreparedV1 {
        schema_version: 1,
        operation_id: request.operation_id.clone(),
        process_nonce: control.native.process.nonce.clone(),
        generation: generation.clone(),
        expires_unix_ms: expires,
        owner_capability: capability.clone(),
    };
    let background_pause_expiry = background_pause.map(|pause| {
        let release = CancellationToken::new();
        let cancelled = release.clone();
        let delay = Duration::from_millis(expires.saturating_sub(unix_ms()));
        tokio::spawn(async move {
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                () = cancelled.cancelled() => {}
            }
            drop(pause);
        });
        release.drop_guard()
    });
    *operation = Some(Preparation {
        operation_id: request.operation_id,
        generation,
        capability,
        expires,
        token,
        owner: Some(owner),
        committed: false,
        _background_pause_expiry: background_pause_expiry,
        peer,
    });
    Ok(Json(response))
}

async fn wait_for_desktop_drain(
    state: &AppState,
    owner: &ShutdownOwner,
    token: PlannedOutageFenceToken,
    budget: Duration,
    upgrading: bool,
) -> Result<(), LocalError> {
    let deadline = tokio::time::Instant::now() + budget;
    loop {
        if state.shutdown.is_cancelled()
            || !state.cluster.operations().outage_is_current(token).await
        {
            return Err(unsafe_shutdown(
                "The shutdown preparation expired or the server is already stopping.",
            ));
        }
        let (active, owned, drain) = tokio::time::timeout_at(deadline, async {
            if upgrading {
                // An offline claim admitted before the fence may register
                // after the first pass. Signal it on the next inventory pass.
                state.offline.yield_preparations_for_upgrade().await;
            }
            cluster_operations::local_media_drain_snapshot_with_sessions(state).await
        })
        .await
        .map_err(|_| unsafe_shutdown("Timed out reading which server work was still active."))?;
        let blocked = if drain.drained && active.total() == 0 && owned.is_empty() {
            // An upgrade spends what is left of its drain on writes that were
            // already admitted, however slow the disk is.
            let inventory_timeout = if upgrading {
                deadline
                    .saturating_duration_since(tokio::time::Instant::now())
                    .max(NATIVE_OUTAGE_INVENTORY_TIMEOUT)
            } else {
                NATIVE_OUTAGE_INVENTORY_TIMEOUT
            };
            match owner
                .adaptive_inventory_is_clear(state, token, inventory_timeout)
                .await
            {
                Ok(()) => return Ok(()),
                Err(error)
                    if upgrading && error.code() == Some("adaptive_outage_cleanup_pending") =>
                {
                    unsafe_shutdown(error.refusal_text())
                }
                Err(error) => return Err(unsafe_shutdown(error.refusal_text())),
            }
        } else {
            drain_blocker(active, owned, drain)
        };
        // An explicit Stop or Restart keeps its short admission-settle window.
        // The installer owns the longer wait for already-admitted work.
        if !upgrading && drain.admissions_in_flight == 0 {
            return Err(blocked);
        }
        let next_check = tokio::time::Instant::now() + UPGRADE_DRAIN_POLL;
        if next_check >= deadline {
            return Err(blocked);
        }
        tokio::time::sleep_until(next_check).await;
    }
}

fn drain_blocker(
    active: LocalMediaSessions,
    owned: OwnedWorkInventory,
    drain: RestartDrainStatus,
) -> LocalError {
    let mut blockers = Vec::new();
    for (count, name) in [
        (active.transcodes, "playback transcode sessions"),
        (active.direct_streams, "direct streams"),
        (
            active.offline_preparations,
            "offline downloads being prepared",
        ),
        (active.live_tv, "live TV streams"),
        (active.recordings, "recordings"),
    ] {
        if count != 0 {
            blockers.push(format!("{count} {name}"));
        }
    }
    if drain.admissions_in_flight != 0 {
        blockers.push(format!(
            "{} server requests or background jobs still in flight",
            drain.admissions_in_flight
        ));
    }
    match owned {
        OwnedWorkInventory::Known { counts } => {
            for (count, name) in [
                (
                    counts.registered_adaptive_attempts,
                    "adaptive transcode attempts",
                ),
                (counts.planning_metadata_roles, "media planning operations"),
                (counts.native_producer_roles, "native media producers"),
                (
                    counts.unknown_resource_roles,
                    "unclassified resource owners",
                ),
                (counts.legacy_hardware_slots, "hardware encoder slots"),
                (counts.legacy_software_threads, "software encoder threads"),
                (counts.legacy_live_waiters, "queued playback starts"),
                (counts.legacy_reservations, "encoder reservations"),
                (
                    counts.live_tv_unreaped_processes,
                    "ended live TV processes still stopping",
                ),
            ] {
                if count != 0 {
                    blockers.push(format!("{count} {name}"));
                }
            }
            if counts.legacy_background_active {
                blockers.push("a background encoder is still stopping".into());
            }
            if counts.background_heavy_held {
                blockers.push("a heavy background media job is still stopping".into());
            }
        }
        OwnedWorkInventory::Unknown { reason } => match reason {
            OwnedWorkUnknown::NotSampled => {
                blockers.push("the server could not sample its active work".into())
            }
            OwnedWorkUnknown::AdmissionsInFlight if drain.admissions_in_flight != 0 => {}
            OwnedWorkUnknown::AdmissionsInFlight => {
                blockers.push("the active work check raced a new server request".into())
            }
            OwnedWorkUnknown::InventoryBusy => {
                blockers.push("reading the active work inventory timed out".into())
            }
            OwnedWorkUnknown::AdaptiveRegistryUnavailable => {
                blockers.push("the adaptive transcode registry is unavailable".into())
            }
            OwnedWorkUnknown::ResourceLedgerUnavailable => {
                blockers.push("the media resource ledger is unavailable".into())
            }
            OwnedWorkUnknown::CounterOverflow => {
                blockers.push("an active resource count overflowed".into())
            }
            OwnedWorkUnknown::NativeCleanupUncertain {
                collector_dropped,
                leader_reap_failed,
                pipe_drain_failed,
                runtime_unavailable,
            } => {
                for (failed, name) in [
                    (collector_dropped, "a native media cleanup task was dropped"),
                    (
                        leader_reap_failed,
                        "a native media subprocess could not be reaped",
                    ),
                    (
                        pipe_drain_failed,
                        "a native media subprocess pipe could not be drained",
                    ),
                    (
                        runtime_unavailable,
                        "the runtime could not finish native media cleanup",
                    ),
                ] {
                    if failed {
                        blockers.push(name.into());
                    }
                }
            }
        },
    }
    if blockers.is_empty() {
        blockers.push("the server could not confirm that all work has stopped".into());
    }
    unsafe_shutdown(format!(
        "Waiting for the server to stop: {}.",
        blockers.join(", ")
    ))
}

fn check_topology(
    membership: &MembershipStatus,
    verdict: &RolloutVerdict,
    node_id: &str,
) -> Result<(), LocalError> {
    topology_allowed(
        membership,
        node_id,
        verdict.safe_to_restart_one,
        verdict.candidate_node_id.as_deref(),
    )
    .map_err(|error| {
        if error.2 != "the current rolling restart verdict does not select this member" {
            return error;
        }
        if let Some(candidate) = &verdict.candidate_node_id {
            return unsafe_shutdown(format!(
                "The cluster selected node {candidate} to restart first."
            ));
        }
        if verdict.blockers.is_empty() {
            return error;
        }
        let blockers = verdict
            .blockers
            .iter()
            .map(|finding| match &finding.node_id {
                Some(node) => format!("{node}: {}", finding.message),
                None => finding.message.clone(),
            })
            .collect::<Vec<_>>();
        unsafe_shutdown(format!(
            "The cluster cannot stop this server: {}.",
            blockers.join(", ")
        ))
    })
}

async fn commit(
    State(state): State<AppState>,
    Extension(context): Extension<Arc<ContextState>>,
    Extension(peer): Extension<Peer>,
    request: Result<Json<ShutdownCommitRequestV1>, axum::extract::rejection::JsonRejection>,
) -> LocalResult<ShutdownCommittedV1> {
    let Json(request) = request.map_err(|_| invalid("invalid shutdown commitment JSON"))?;
    // Continue through a disconnected HTTP waiter: after atomic commitment,
    // cancellation belongs to the daemon, not to the controller connection.
    let operation_guard = state
        .cluster
        .operations()
        .claim_outage_operation()
        .map_err(|_| unsafe_shutdown("another planned outage operation is resolving"))?;
    tokio::spawn(async move {
        let _operation_guard = operation_guard;
        commit_owned(state, context, peer, request).await
    })
    .await
    .map_err(|_| unsafe_shutdown("native commitment owner failed"))?
}
async fn commit_owned(
    state: AppState,
    context: Arc<ContextState>,
    peer: Peer,
    request: ShutdownCommitRequestV1,
) -> LocalResult<ShutdownCommittedV1> {
    binding(&context.control, &peer, &request.process_nonce)?;
    let mut operation = context.control.operation.lock().await;
    let prepared = validate_preparation(&mut operation, &request, &peer)?;
    if prepared.committed {
        return Err(unsafe_shutdown("shutdown is already committed"));
    }
    let owner = prepared
        .owner
        .as_ref()
        .ok_or_else(|| unsafe_shutdown("the shutdown preparation owner is missing"))?;
    match owner {
        ShutdownOwner::Native(_) => {
            // Drain callers before waiting on blocking SQLite operations.
            let (active, owned, drain) =
                cluster_operations::local_media_drain_snapshot_with_sessions(&state).await;
            if active.total() != 0 || !owned.is_empty() || !drain.drained {
                return Err(drain_blocker(active, owned, drain));
            }
        }
        ShutdownOwner::Replicated(lease) => {
            // Reassert the exact original claim and deadline before checking
            // topology. A cancelled claim cannot authorize the final drain.
            state
                .cluster
                .operations()
                .commit_outage_claim(lease.claim())
                .await
                .map_err(|_| {
                    unsafe_shutdown("the exact replicated preparation was cancelled or superseded")
                })?;
            current_topology(&state).await?;
            let evidence = cluster_operations::recheck_desktop_preparation(&state, prepared.token)
                .await
                .map_err(|_| unsafe_shutdown("fresh cluster verdict is unavailable"))?;
            check_topology(&evidence.membership, &evidence.verdict, &state.node_id)?;
            if topology_generation(&evidence.membership) != prepared.generation {
                return Err(unsafe_shutdown(
                    "topology or protocol generation changed; prepare again",
                ));
            }
        }
    }
    // An earlier empty page cannot authorize final commitment.
    owner
        .adaptive_inventory_is_clear(
            &state,
            prepared.token,
            NATIVE_COMMIT_INVENTORY_TIMEOUT.min(Duration::from_millis(
                prepared.expires.saturating_sub(unix_ms()),
            )),
        )
        .await
        .map_err(|error| unsafe_shutdown(error.refusal_text()))?;
    let (active, owned, drain) =
        cluster_operations::local_media_drain_snapshot_with_sessions(&state).await;
    if !owned.is_empty() || !drain.drained {
        return Err(drain_blocker(active, owned, drain));
    }
    binding(&context.control, &peer, &request.process_nonce)?;
    if !state
        .cluster
        .operations()
        .commit_desktop_fence(prepared.token, active.total())
        .await
    {
        return Err(unsafe_shutdown(
            "preparation expired or media ownership changed before commitment",
        ));
    }
    prepared.committed = true;
    if let Some(ShutdownOwner::Replicated(lease)) = prepared.owner.take() {
        lease.disarm();
    }
    state.shutdown.cancel();
    Ok(Json(ShutdownCommittedV1 {
        schema_version: 1,
        operation_id: prepared.operation_id.clone(),
        process_nonce: context.control.native.process.nonce.clone(),
        generation: prepared.generation.clone(),
        committed: true,
    }))
}
async fn cancel(
    State(state): State<AppState>,
    Extension(context): Extension<Arc<ContextState>>,
    Extension(peer): Extension<Peer>,
    request: Result<Json<ShutdownCommitRequestV1>, axum::extract::rejection::JsonRejection>,
) -> LocalResult<serde_json::Value> {
    let Json(request) = request.map_err(|_| invalid("invalid shutdown cancellation JSON"))?;
    binding(&context.control, &peer, &request.process_nonce)?;
    let mut operation = context.control.operation.lock().await;
    let prepared = owned_preparation(&mut operation, &request, &peer)?;
    if prepared.committed {
        return Err(unsafe_shutdown("committed shutdown cannot be cancelled"));
    }
    let prepared = operation.take().expect("validated preparation");
    if let Some(ShutdownOwner::Replicated(lease)) = prepared.owner {
        // The exact preparation can no longer commit. Normally the cluster
        // releases it here. On timeout, Drop retains the fence while cleanup
        // resolves the replicated outcome.
        let _ = tokio::time::timeout(OUTAGE_RELEASE_WAIT, lease.release()).await;
    } else {
        state
            .cluster
            .operations()
            .cancel_outage_fence(prepared.token, 0)
            .await;
    }
    Ok(Json(
        serde_json::json!({"schema_version":1,"cancelled":true}),
    ))
}
fn validate_preparation<'a>(
    operation: &'a mut Option<Preparation>,
    request: &ShutdownCommitRequestV1,
    peer: &Peer,
) -> Result<&'a mut Preparation, LocalError> {
    let prepared = owned_preparation(operation, request, peer)?;
    if !prepared.committed && prepared.expires <= unix_ms() {
        return Err(LocalError::new(
            StatusCode::GONE,
            "unsafe_shutdown",
            "preparation expired; prepare again",
        ));
    }
    Ok(prepared)
}
fn owned_preparation<'a>(
    operation: &'a mut Option<Preparation>,
    request: &ShutdownCommitRequestV1,
    peer: &Peer,
) -> Result<&'a mut Preparation, LocalError> {
    let prepared = operation
        .as_mut()
        .ok_or_else(|| unsafe_shutdown("there is no prepared operation"))?;
    if request.schema_version != 1
        || prepared.operation_id != request.operation_id
        || prepared.generation != request.generation
        || prepared.capability != request.owner_capability
        || prepared.peer.uid != peer.uid
        || prepared.peer.pid != peer.pid
        || prepared.peer.generation != peer.generation
        || prepared.peer.connection_id != peer.connection_id
    {
        return Err(LocalError::new(
            StatusCode::FORBIDDEN,
            "authorization_denied",
            "operation ownership or generation does not match",
        ));
    }
    Ok(prepared)
}

async fn current_topology(state: &AppState) -> Result<MembershipStatus, LocalError> {
    if !state.cluster.operations().ready() {
        return Err(unsafe_shutdown(
            "local serving authority is unavailable; use administrator maintenance",
        ));
    }
    let status = tokio::time::timeout(Duration::from_secs(5), state.cluster.membership_status())
        .await
        .map_err(|_| unsafe_shutdown("topology observation timed out"))?
        .map_err(|_| unsafe_shutdown("topology is unknown; use administrator maintenance"))?;
    check_live_membership(&status, &state.node_id)?;
    Ok(status)
}

fn check_live_membership(status: &MembershipStatus, node: &str) -> Result<(), LocalError> {
    if status.local_node_id != node {
        return Err(unsafe_shutdown(
            "The cluster reports a different local node identity.",
        ));
    }
    if status.replication.backend != ReplicationBackend::Replicated {
        return Err(unsafe_shutdown(
            "The server is still activating its replicated database.",
        ));
    }
    if status.recovery.required {
        return Err(unsafe_shutdown("The cluster database requires recovery."));
    }
    if !status.recovery.quorum_available {
        return Err(unsafe_shutdown(
            "The cluster does not have a voting quorum.",
        ));
    }
    if !status.recovery.leader_elected {
        return Err(unsafe_shutdown("The cluster has no elected leader."));
    }
    if status.replication.health != ReplicationHealth::InSync {
        return Err(unsafe_shutdown(
            "The local database is not in sync with the cluster.",
        ));
    }
    Ok(())
}

fn topology_allowed(
    status: &MembershipStatus,
    node: &str,
    rolling_safe: bool,
    candidate: Option<&str>,
) -> Result<(), LocalError> {
    check_live_membership(status, node)?;
    let local = status
        .nodes
        .iter()
        .find(|n| n.node_id == node)
        .ok_or_else(|| unsafe_shutdown("local member is absent from committed topology"))?;
    if local.removal_pending {
        return Err(unsafe_shutdown("The cluster is removing this server."));
    }
    if local.maintenance {
        return Err(unsafe_shutdown(
            "This server is already in cluster maintenance.",
        ));
    }
    if status.protocol.active_min < status.protocol.binary_min
        || status.protocol.active_max > status.protocol.binary_max
    {
        return Err(unsafe_shutdown(
            "This server's supported protocol range does not cover the cluster's active range.",
        ));
    }
    let sole_voter = status.capacity.voting_nodes == 1
        && status.capacity.non_voting_replicas == 0
        && status.nodes.len() == 1
        && local.is_voter
        && local.role == plurx_core::cluster::membership_types::NodeRole::Voter;
    if sole_voter || (rolling_safe && candidate == Some(node)) {
        Ok(())
    } else {
        Err(unsafe_shutdown(
            "the current rolling restart verdict does not select this member",
        ))
    }
}
fn topology_generation(status: &MembershipStatus) -> String {
    let mut nodes: Vec<_> = status
        .nodes
        .iter()
        .map(|n| {
            (
                &n.node_id,
                serde_json::to_string(&n.role).expect("role serialization"),
                n.is_voter,
                n.removal_pending,
                n.maintenance,
                n.learner_protocol_ready,
            )
        })
        .collect();
    nodes.sort();
    hex::encode(Sha256::digest(
        serde_json::to_vec(&(
            nodes,
            status.protocol.active_min,
            status.protocol.active_max,
        ))
        .expect("topology serialization"),
    ))
}
fn unix_ms() -> u64 {
    crate::media_sessions::unix_ms().try_into().unwrap_or(0)
}

#[cfg(test)]
mod tests;
