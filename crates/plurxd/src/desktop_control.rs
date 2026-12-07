//! Peer-bound native lifecycle IPC. Never mounted on the TCP router.
//! The companion owns supervisors and installation; this module owns only
//! admissions, the exact running process and its durable shutdown evidence.
#[cfg(target_os = "macos")]
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{ensure, Context};
use axum::{
    extract::{DefaultBodyLimit, Extension, FromRequestParts, State},
    http::{Request, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use plurx_core::cluster::{
    membership_types::MembershipStatus,
    replication_status::{ReplicationBackend, ReplicationHealth},
};
use plurx_desktop_control::descendants::{self, ChildJournal};
use plurx_desktop_control::protocol::{
    ChildrenReapedV1, DaemonIdentityV1, ExitClass, NamedProcessV1, Operation, ProcessIdentityV1,
    ShutdownCommitRequestV1, ShutdownCommittedV1, ShutdownPrepareRequestV1, ShutdownPreparedV1,
    ShutdownReceiptV1, ShutdownStatusV1, SupervisorIdentityV1, SupervisorKind,
};
use sha2::{Digest, Sha256};
use tokio::net::{UnixListener, UnixStream};
use tokio_util::sync::CancellationToken;

use crate::{
    cluster::NativeDesktopOutage,
    http::{
        cluster_operations::{
            self, LocalMediaSessions, PlannedOutageLeaseGuard, PlannedOutageOperation,
            RolloutVerdict,
        },
        error::ApiError,
    },
    serving_fence::{
        OwnedWorkInventory, OwnedWorkUnknown, PlannedOutageFenceToken, RestartDrainStatus,
    },
    state::AppState,
};

const PREPARATION_MS: u64 = 60_000;
const UPGRADE_DRAIN: Duration = Duration::from_secs(30);
const OUTAGE_RELEASE_WAIT: Duration = Duration::from_secs(2);
const OUTAGE_PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(15);
const NATIVE_OUTAGE_INVENTORY_TIMEOUT: Duration = Duration::from_secs(2);
const UPGRADE_DRAIN_POLL: Duration = Duration::from_millis(200);
const IPC_DRAIN: Duration = Duration::from_secs(5);

#[derive(Clone)]
struct Peer {
    uid: u32,
    pid: u32,
    generation: String,
    connection_id: String,
}
impl Peer {
    fn from_socket(socket: &UnixStream) -> anyhow::Result<Self> {
        let cred = socket.peer_cred()?;
        #[cfg(target_os = "linux")]
        let pid = cred
            .pid()
            .and_then(|pid| u32::try_from(pid).ok())
            .context("missing peer PID")?;
        #[cfg(target_os = "macos")]
        let pid = {
            let mut pid: libc::pid_t = 0;
            let mut len = std::mem::size_of_val(&pid) as libc::socklen_t;
            // SAFETY: valid connected socket, initialized fixed-size PID buffer.
            let result = unsafe {
                libc::getsockopt(
                    socket.as_raw_fd(),
                    libc::SOL_LOCAL,
                    libc::LOCAL_PEERPID,
                    (&mut pid as *mut libc::pid_t).cast(),
                    &mut len,
                )
            };
            ensure!(result == 0 && pid > 0, "missing local peer PID");
            pid as u32
        };
        Ok(Self {
            uid: cred.uid(),
            pid,
            // A restricted /proc may hide an unrelated desktop/root-helper
            // process. Kernel credentials still authorize this held socket;
            // an unguessable connection identity forbids preparation transfer
            // even when the optional client start generation cannot be read.
            generation: process_generation(pid).unwrap_or_default(),
            connection_id: random_capability(),
        })
    }
    fn current(&self) -> bool {
        self.generation.is_empty()
            || process_generation(self.pid).is_ok_and(|generation| generation == self.generation)
    }
    fn native_owner(&self, owner: u32) -> bool {
        #[cfg(target_os = "linux")]
        {
            let _ = owner;
            self.uid == 0
        }
        #[cfg(target_os = "macos")]
        {
            self.uid == owner
        }
    }
}

pub(crate) struct DesktopControl {
    installation_id: String,
    socket: PathBuf,
    receipts: PathBuf,
    process: ProcessIdentityV1,
    supervisor: SupervisorIdentityV1,
    operation: tokio::sync::Mutex<Option<Preparation>>,
    http_drained: AtomicBool,
    auxiliary_drained: AtomicBool,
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

/// Whether this process confined the launch lock its wrapper named.
static LAUNCH_LOCK_CONFINED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// The wrapper's shared launch lock stands for this daemon process alone, but
/// it arrives inheritable so it could cross the wrapper's exec. Mark it
/// close-on-exec before any thread or child exists; otherwise every media
/// child shares the lock and can refuse the installation that follows a clean
/// stop. A wrapper from before the descriptor was named leaves nothing to
/// confine; `from_environment` reports that once logging exists.
pub(crate) fn confine_launch_lock() -> anyhow::Result<()> {
    let Some(receipts) = std::env::var_os("PLURX_DESKTOP_RECEIPT_DIR") else {
        return Ok(());
    };
    let state = Path::new(&receipts)
        .parent()
        .context("desktop receipt directory has no parent")?;
    let confined = plurx_desktop_control::launch_lock::confine_inherited_from_environment(state)
        .map_err(|error| anyhow::anyhow!(error.message))
        .context("confining the inherited launch lock")?;
    let _ = LAUNCH_LOCK_CONFINED.set(confined);
    journal_children();
    Ok(())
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
        let clear = tokio::time::timeout(
            NATIVE_OUTAGE_INVENTORY_TIMEOUT,
            native.adaptive_inventory_is_empty(&state.node_id),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| {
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

/// The journal the service launch named, kept from the first child on so the
/// next launch can end what this process leaves if it is killed.
static CHILD_JOURNAL: std::sync::OnceLock<Arc<ChildJournal>> = std::sync::OnceLock::new();

fn journal_children() {
    let Some(path) = std::env::var_os(descendants::JOURNAL_ENV) else {
        return;
    };
    // Children have no use for the path.
    std::env::remove_var(descendants::JOURNAL_ENV);
    let journal = Arc::new(ChildJournal::new(PathBuf::from(path)));
    if CHILD_JOURNAL.set(Arc::clone(&journal)).is_ok() {
        plurx_core::process::lifetime::observe_spawns(move |pid| journal.record(pid));
    }
}

/// Where an orphan of a group whose leader already exited must be running
/// from to be ours: every version closure of a packaged runtime
/// (`<runtime>/versions/<v>/runtime/plurxd`), else this executable's
/// directory. Canonical, as the kernel reports executable paths.
fn orphan_root() -> Option<PathBuf> {
    let exe = std::fs::canonicalize(std::env::current_exe().ok()?).ok()?;
    let directory = exe.parent()?;
    let versions = directory.parent().and_then(Path::parent);
    Some(
        versions
            .filter(|versions| versions.file_name().is_some_and(|name| name == "versions"))
            .unwrap_or(directory)
            .to_path_buf(),
    )
}

/// A stopped daemon leaves no descendants. Called once serving has ended:
/// the launcher starts nothing more, then every remaining descendant (and
/// every group a journaled child led) is ended, SIGTERM first. Survivors make
/// the exit unclean. A clean result clears the journal.
pub(crate) async fn end_children() -> ChildrenReapedV1 {
    let journal = CHILD_JOURNAL.get().cloned();
    let outcome = tokio::task::spawn_blocking(move || {
        // Waits for spawns in flight, so off the async workers.
        plurx_core::process::lifetime::close();
        let recorded = journal.as_ref().map(|j| j.children()).unwrap_or_default();
        let runtime = orphan_root();
        let outcome = descendants::reap_descendants(
            std::process::id(),
            &recorded,
            runtime.as_deref(),
            descendants::ReapTimings::SHUTDOWN,
        );
        if outcome.survivors.is_empty() {
            if let Some(journal) = &journal {
                if let Err(error) = journal.clear() {
                    tracing::warn!(%error, "child journal not cleared after a clean reap");
                }
            }
        }
        outcome
    })
    .await
    .unwrap_or_else(|error| {
        tracing::error!(%error, "child reap did not run");
        descendants::ReapOutcome {
            ended: Vec::new(),
            survivors: vec![NamedProcessV1 {
                pid: 0,
                name: "unknown".into(),
            }],
        }
    });
    if !outcome.ended.is_empty() {
        tracing::info!(
            ended = %descendants::describe(&outcome.ended),
            "ended child processes at shutdown"
        );
    }
    if !outcome.survivors.is_empty() {
        tracing::error!(
            survivors = %descendants::describe(&outcome.survivors),
            "child processes outlived shutdown"
        );
    }
    ChildrenReapedV1 {
        ended: u32::try_from(outcome.ended.len()).unwrap_or(u32::MAX),
        survivors: outcome.survivors,
    }
}

impl DesktopControl {
    pub(crate) fn from_environment() -> anyhow::Result<Option<Arc<Self>>> {
        let values = [
            "PLURX_DESKTOP_INSTALLATION_ID",
            "PLURX_DESKTOP_CONTROL_SOCKET",
            "PLURX_DESKTOP_RECEIPT_DIR",
        ]
        .map(std::env::var_os);
        if values.iter().all(Option::is_none) {
            return Ok(None);
        }
        let [id, socket, receipts] = values;
        let installation_id = id
            .context("missing desktop installation ID")?
            .into_string()
            .map_err(|_| anyhow::anyhow!("invalid installation ID"))?;
        uuid::Uuid::parse_str(&installation_id).context("invalid installation UUID")?;
        let socket = PathBuf::from(socket.context("missing desktop control socket")?);
        let receipts = PathBuf::from(receipts.context("missing desktop receipt directory")?);
        // SAFETY: geteuid has no preconditions and does not change process state.
        let uid = unsafe { libc::geteuid() };
        #[cfg(target_os = "linux")]
        {
            ensure!(
                uid != 0,
                "managed server must use its dedicated service user"
            );
            ensure!(
                socket == Path::new("/run/plurx/desktop-control.sock")
                    && receipts == Path::new("/var/lib/plurx-control/shutdown-receipts"),
                "unexpected managed control paths"
            );
        }
        #[cfg(target_os = "macos")]
        {
            let root = PathBuf::from(std::env::var_os("HOME").context("missing native home")?)
                .join("Library/Application Support/plurx/runtime/control");
            ensure!(
                socket == root.join("desktop-control.sock")
                    && receipts == root.join("shutdown-receipts"),
                "unexpected native control paths"
            );
        }
        validate_directory(socket.parent().context("missing socket parent")?, uid)?;
        validate_directory(&receipts, uid)?;
        if LAUNCH_LOCK_CONFINED.get() != Some(&true) {
            tracing::warn!(
                "the service wrapper named no launch-lock descriptor; children of this server share its launch lock until the wrapper is upgraded"
            );
        }
        let start_generation = process_generation(std::process::id())?;
        #[cfg(target_os = "linux")]
        let supervisor = SupervisorIdentityV1 {
            kind: SupervisorKind::Systemd,
            name: "plurxd.service".into(),
            invocation_id: {
                let invocation = std::env::var("INVOCATION_ID")
                    .context("managed service lacks systemd invocation ID")?;
                ensure!(
                    invocation.len() == 32 && invocation.bytes().all(|b| b.is_ascii_hexdigit()),
                    "invalid systemd invocation ID"
                );
                invocation
            },
        };
        #[cfg(target_os = "macos")]
        let supervisor = SupervisorIdentityV1 {
            kind: SupervisorKind::Launchd,
            name: "com.plurx.plurxd".into(),
            invocation_id: start_generation.clone(),
        };
        Ok(Some(Arc::new(Self {
            installation_id,
            socket,
            receipts,
            process: ProcessIdentityV1 {
                pid: std::process::id(),
                uid,
                start_generation,
                nonce: random_capability(),
            },
            supervisor,
            operation: tokio::sync::Mutex::new(None),
            http_drained: AtomicBool::new(false),
            auxiliary_drained: AtomicBool::new(true),
        })))
    }

    pub(crate) async fn is_committed(&self) -> bool {
        self.operation
            .lock()
            .await
            .as_ref()
            .is_some_and(|operation| operation.committed)
    }

    pub(crate) fn record_http_drain(&self, clean: bool) {
        self.http_drained.store(clean, Ordering::Release);
    }
    pub(crate) fn record_auxiliary_failure(&self) {
        self.auxiliary_drained.store(false, Ordering::Release);
    }

    /// Called after the selected store has closed, before run() can return.
    /// An interrupted/failed fsync propagates failure, never a clean receipt.
    pub(crate) async fn finish(
        &self,
        store_closed: bool,
        children: ChildrenReapedV1,
    ) -> anyhow::Result<()> {
        let operation = self.operation.lock().await;
        let Some(prepared) = operation.as_ref().filter(|prepared| prepared.committed) else {
            return Ok(());
        };
        let http_drained = self.http_drained.load(Ordering::Acquire);
        let auxiliary_drained = self.auxiliary_drained.load(Ordering::Acquire);
        let children_ended = children.survivors.is_empty();
        let exit_class = if auxiliary_drained && children_ended {
            classify_exit(http_drained, store_closed)
        } else {
            ExitClass::Unclean
        };
        let receipt = ShutdownReceiptV1 {
            schema_version: 1,
            operation_id: prepared.operation_id.clone(),
            process: self.process.clone(),
            generation: prepared.generation.clone(),
            http_drained,
            store_closed,
            exit_class,
            // Written only when something survived: a controller from before
            // the field cannot parse it, and refuses that stop either way.
            children_reaped: (!children_ended).then_some(children),
        };
        write_receipt(&self.receipts, &receipt)?;
        ensure!(
            http_drained && store_closed && auxiliary_drained && children_ended,
            "native shutdown did not drain and close cleanly"
        );
        Ok(())
    }

    pub(crate) async fn serve(
        self: &Arc<Self>,
        state: AppState,
        browser_origin: String,
    ) -> anyhow::Result<DesktopServer> {
        validate_directory(
            self.socket.parent().context("missing socket parent")?,
            self.process.uid,
        )?;
        if let Ok(metadata) = std::fs::symlink_metadata(&self.socket) {
            use std::os::unix::fs::FileTypeExt;
            ensure!(
                metadata.file_type().is_socket() && metadata.uid() == self.process.uid,
                "unexpected control socket owner/type"
            );
            ensure!(
                UnixStream::connect(&self.socket).await.is_err(),
                "another native controller listener is running"
            );
            std::fs::remove_file(&self.socket)?;
        }
        let listener = UnixListener::bind(&self.socket).context("bind native control socket")?;
        #[cfg(target_os = "linux")]
        let mode = 0o666;
        #[cfg(target_os = "macos")]
        let mode = 0o600;
        std::fs::set_permissions(&self.socket, std::fs::Permissions::from_mode(mode))?;
        let daemon_identity = DaemonIdentityV1 {
            schema_version: 1,
            installation_id: self.installation_id.clone(),
            process: self.process.clone(),
            node_id: state.node_id.clone(),
            instance_id: state.store.instance_id().await?,
            version: crate::version::SEMVER.into(),
            build: crate::version::SOURCE_COMMIT.into(),
            browser_origin,
            supervisor: self.supervisor.clone(),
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
            .merge(crate::http::desktop_auth_router())
            .layer(Extension(context))
            .layer(DefaultBodyLimit::max(16 * 1024))
            .with_state(state);
        let stop = CancellationToken::new();
        let stopping = stop.clone();
        let path = self.socket.clone();
        let task = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    () = stopping.cancelled() => break,
                    accepted = listener.accept() => {
                        let (socket, _) = accepted?;
                        if connections.len() >= 32 { continue; }
                        let Ok(peer) = Peer::from_socket(&socket) else { continue; };
                        let app = app.clone().layer(Extension(peer));
                        let stop_connection = stopping.clone();
                        connections.spawn(async move {
                            let connection = hyper::server::conn::http1::Builder::new()
                                .header_read_timeout(Duration::from_secs(10)).timer(hyper_util::rt::TokioTimer::new())
                                .serve_connection(TokioIo::new(socket), TowerToHyperService::new(app));
                            tokio::pin!(connection);
                            tokio::select! {
                                result = &mut connection => { let _ = result; }
                                () = stop_connection.cancelled() => {
                                    connection.as_mut().graceful_shutdown();
                                    let _ = tokio::time::timeout(IPC_DRAIN, &mut connection).await;
                                }
                            }
                        });
                    }
                    Some(_) = connections.join_next(), if !connections.is_empty() => {}
                }
            }
            while connections.join_next().await.is_some() {}
            std::fs::remove_file(path)?;
            Ok(())
        });
        Ok(DesktopServer { stop, task })
    }
}

pub(crate) struct DesktopServer {
    stop: CancellationToken,
    task: tokio::task::JoinHandle<anyhow::Result<()>>,
}
impl DesktopServer {
    pub(crate) async fn finish(self) -> anyhow::Result<()> {
        self.stop.cancel();
        self.task.await??;
        Ok(())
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
        || nonce != control.process.nonce
        || process_generation(control.process.pid).ok().as_ref()
            != Some(&control.process.start_generation)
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
    if peer.native_owner(context.control.process.uid) {
        return next.run(request).await;
    }
    let (mut parts, body) = request.into_parts();
    if let Err(error) =
        crate::http::extract::AdminUser::from_request_parts(&mut parts, &state).await
    {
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
    if uninitialized && !peer.native_owner(control.process.uid) {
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
        process_nonce: control.process.nonce.clone(),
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
            match owner.adaptive_inventory_is_clear(state, token).await {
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
        .adaptive_inventory_is_clear(&state, prepared.token)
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
        process_nonce: context.control.process.nonce.clone(),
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
fn random_capability() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}
fn unix_ms() -> u64 {
    crate::media_sessions::unix_ms().try_into().unwrap_or(0)
}
fn classify_exit(http_drained: bool, store_closed: bool) -> ExitClass {
    match (http_drained, store_closed) {
        (true, true) => ExitClass::Clean,
        (false, true) => ExitClass::DrainFailed,
        (true, false) => ExitClass::StoreFailed,
        (false, false) => ExitClass::Unclean,
    }
}
fn validate_directory(path: &Path, owner: u32) -> anyhow::Result<()> {
    ensure!(
        path.is_absolute(),
        "control state must use an absolute path"
    );
    let leaf = std::fs::symlink_metadata(path)?;
    ensure!(
        leaf.is_dir()
            && !leaf.file_type().is_symlink()
            && leaf.uid() == owner
            && leaf.mode() & 0o022 == 0,
        "control directory has unsafe ownership or permissions"
    );
    for parent in path.ancestors().skip(1) {
        let metadata = std::fs::symlink_metadata(parent)?;
        ensure!(
            metadata.is_dir()
                && !metadata.file_type().is_symlink()
                && (metadata.uid() == 0 || metadata.uid() == owner)
                && metadata.mode() & 0o022 == 0,
            "control ancestor has unsafe ownership or permissions"
        );
    }
    Ok(())
}
fn write_receipt(directory: &Path, receipt: &ShutdownReceiptV1) -> anyhow::Result<()> {
    use std::io::Write;
    validate_directory(directory, receipt.process.uid)?;
    uuid::Uuid::parse_str(&receipt.operation_id)?;
    let temporary = directory.join(format!(
        ".{}.{}.tmp",
        receipt.operation_id,
        uuid::Uuid::new_v4()
    ));
    let final_path = directory.join(format!("{}.json", receipt.operation_id));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    let bytes = serde_json::to_vec(receipt)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    std::fs::rename(&temporary, final_path)?;
    std::fs::File::open(directory)?.sync_all()?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn process_generation(pid: u32) -> anyhow::Result<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    // comm may contain spaces and parentheses; the last ')' terminates it.
    stat.rsplit_once(')')
        .and_then(|(_, fields)| fields.split_whitespace().nth(19))
        .map(str::to_owned)
        .context("invalid process start generation")
}
#[cfg(target_os = "macos")]
fn process_generation(pid: u32) -> anyhow::Result<String> {
    // SAFETY: zeroed C record of the exact size supplied to proc_pidinfo.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of_val(&info);
    let result = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size as libc::c_int,
        )
    };
    ensure!(
        result == size as libc::c_int && info.pbi_pid == pid,
        "cannot prove process generation"
    );
    Ok(format!(
        "{}:{}",
        info.pbi_start_tvsec, info.pbi_start_tvusec
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use plurx_core::cluster::migration::status::ReplicationMonitor;
    use tower::ServiceExt;

    fn peer() -> Peer {
        Peer {
            uid: unsafe { libc::geteuid() },
            pid: std::process::id(),
            generation: process_generation(std::process::id()).expect("desktop control fixture"),
            connection_id: "test-held-connection".into(),
        }
    }
    fn control(receipts: PathBuf) -> Arc<DesktopControl> {
        let peer = peer();
        Arc::new(DesktopControl {
            installation_id: uuid::Uuid::new_v4().to_string(),
            socket: receipts.join("socket"),
            receipts,
            process: ProcessIdentityV1 {
                pid: peer.pid,
                uid: peer.uid,
                start_generation: peer.generation,
                nonce: random_capability(),
            },
            supervisor: SupervisorIdentityV1 {
                kind: SupervisorKind::Launchd,
                name: "com.plurx.plurxd".into(),
                invocation_id: "test".into(),
            },
            operation: tokio::sync::Mutex::new(None),
            http_drained: AtomicBool::new(false),
            auxiliary_drained: AtomicBool::new(true),
        })
    }
    fn context(control: Arc<DesktopControl>) -> Arc<ContextState> {
        Arc::new(ContextState {
            identity: DaemonIdentityV1 {
                schema_version: 1,
                installation_id: control.installation_id.clone(),
                process: control.process.clone(),
                node_id: "node-1".into(),
                instance_id: "instance".into(),
                version: "0.7.0".into(),
                build: "test".into(),
                browser_origin: "http://127.0.0.1:8080".into(),
                supervisor: control.supervisor.clone(),
                ready: true,
            },
            control,
        })
    }
    async fn prepared(
        fence: &crate::serving_fence::ServingFence,
        expires: u64,
    ) -> (Preparation, ShutdownCommitRequestV1) {
        let token = fence
            .begin_desktop_preparation_until(expires)
            .await
            .expect("desktop control fixture");
        let operation_id = uuid::Uuid::new_v4().to_string();
        let capability = random_capability();
        let generation = "topology-1".to_owned();
        let request = ShutdownCommitRequestV1 {
            schema_version: 1,
            operation_id: operation_id.clone(),
            process_nonce: "nonce".into(),
            generation: generation.clone(),
            owner_capability: capability.clone(),
        };
        (
            Preparation {
                operation_id,
                generation,
                capability,
                expires,
                token,
                owner: None,
                committed: false,
                _background_pause_expiry: None,
                peer: peer(),
            },
            request,
        )
    }
    fn membership(voters: usize) -> MembershipStatus {
        let nodes: Vec<_> = (1..=voters).map(|i| serde_json::json!({"node_id":format!("node-{i}"),"hostname":format!("node-{i}"),"advertised_host":"localhost","raft_id":i,"role":"voter","is_voter":true,"is_leader":i==1,"reachable":true,"last_seen_at":1,"removal_pending":false,"learner_protocol_ready":true})).collect();
        serde_json::from_value(serde_json::json!({"local_node_id":"node-1","availability":"single_node","nodes":nodes,
            "replication":{"backend":"replicated","health":"in_sync","clustered":voters>1,"last_applied_term":1,"last_applied_index":1,"checked_at":1,"explanation":"test"},
            "capacity":{"voting_nodes":voters,"voting_quorum":voters/2+1,"voting_failure_tolerance":0,"non_voting_replicas":0,"ready_read_workers":0},
            "protocol":{"active_min":1,"active_max":1,"binary_min":1,"binary_max":1,"learner_protocol_active":false,"learner_protocol_pending":[]},
            "recovery":{"required":false,"quorum_available":true,"reachable_voters":voters,"required_voters":voters/2+1,"leader_elected":true,"permanent_majority_loss_supported":false}
        })).expect("desktop control fixture")
    }

    #[test]
    fn native_sole_voter_downtime_and_rolling_candidates_have_distinct_rules() {
        let sole = membership(1);
        assert!(topology_allowed(&sole, "node-1", false, None).is_ok());
        let multi = membership(3);
        assert!(topology_allowed(&multi, "node-1", false, None).is_err());
        assert!(topology_allowed(&multi, "node-1", true, Some("node-2")).is_err());
        assert!(topology_allowed(&multi, "node-1", true, Some("node-1")).is_ok());
        let mut learner = sole.clone();
        learner.nodes[0].is_voter = false;
        learner.capacity.non_voting_replicas = 1;
        assert!(topology_allowed(&learner, "node-1", false, None).is_err());
        let mut removed = sole.clone();
        removed.nodes[0].removal_pending = true;
        assert!(topology_allowed(&removed, "node-1", true, Some("node-1")).is_err());
        let mut recovery = sole.clone();
        recovery.recovery.required = true;
        assert!(topology_allowed(&recovery, "node-1", true, Some("node-1")).is_err());
        let mut stale = sole.clone();
        stale.replication.health = ReplicationHealth::Degraded;
        assert!(topology_allowed(&stale, "node-1", true, Some("node-1")).is_err());
        let mut sqlite = sole.clone();
        sqlite.replication.backend = ReplicationBackend::Sqlite;
        assert!(topology_allowed(&sqlite, "node-1", true, Some("node-1")).is_err());
        let mut incompatible = sole;
        incompatible.protocol.active_max = 99;
        assert!(topology_allowed(&incompatible, "node-1", true, Some("node-1")).is_err());
    }

    #[test]
    fn generation_binds_membership_and_protocol_without_heartbeat_churn() {
        let mut status = membership(1);
        let generation = topology_generation(&status);
        status.nodes[0].last_seen_at += 100;
        status.nodes[0].active_media_sessions = 2;
        assert_eq!(generation, topology_generation(&status));
        status.nodes[0].is_voter = false;
        assert_ne!(generation, topology_generation(&status));
        status.nodes[0].is_voter = true;
        status.protocol.active_max += 1;
        assert_ne!(generation, topology_generation(&status));
    }

    #[tokio::test]
    async fn kernel_peer_and_fresh_nonce_reject_process_generation_reuse() {
        let (one, _two) = UnixStream::pair().expect("desktop control fixture");
        let actual = Peer::from_socket(&one).expect("desktop control fixture");
        assert_eq!(actual.pid, std::process::id());
        assert_eq!(actual.uid, peer().uid);
        assert!(actual.current());
        let control = control(PathBuf::new());
        assert!(binding(&control, &actual, &control.process.nonce).is_ok());
        assert!(binding(&control, &actual, "old process nonce").is_err());
        let reused = Peer {
            generation: "old generation".into(),
            ..actual
        };
        assert!(binding(&control, &reused, &control.process.nonce).is_err());
        assert_ne!(
            control.process.nonce,
            super::tests::control(PathBuf::new()).process.nonce
        );
    }

    #[tokio::test]
    async fn anonymous_nonowner_cannot_mutate_local_server() {
        let state = crate::http::source_actor_test_state();
        let control = control(PathBuf::new());
        let unauthorized_peer = Peer {
            uid: control.process.uid.saturating_add(1),
            ..peer()
        };
        let app = Router::new()
            .route(
                "/local/v1/shutdown/prepare",
                post(|| async { StatusCode::NO_CONTENT }),
            )
            .route_layer(middleware::from_fn_with_state(state.clone(), authorize))
            .layer(Extension(context(control)))
            .layer(Extension(unauthorized_peer))
            .with_state(state);
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/local/v1/shutdown/prepare")
                    .body(axum::body::Body::empty())
                    .expect("desktop control fixture"),
            )
            .await
            .expect("desktop control fixture");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn unix_identity_and_auth_use_one_kernel_bound_connection_and_no_tcp_route() {
        let directory =
            tempfile::tempdir_in(std::env::current_dir().expect("desktop control fixture"))
                .expect("desktop control fixture");
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("desktop control fixture");
        let control = control(directory.path().to_owned());
        let state = crate::http::source_actor_test_state();
        let server = control
            .serve(state.clone(), "http://127.0.0.1:8080".into())
            .await
            .expect("desktop control fixture");
        let socket = UnixStream::connect(&control.socket)
            .await
            .expect("desktop control fixture");
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(socket))
            .await
            .expect("desktop control fixture");
        let connection = tokio::spawn(connection);
        let response = sender
            .send_request(
                Request::builder()
                    .uri("/local/v1/identity")
                    .body(axum::body::Body::empty())
                    .expect("desktop control fixture"),
            )
            .await
            .expect("desktop control fixture");
        assert_eq!(response.status(), StatusCode::OK);
        use http_body_util::BodyExt;
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("desktop control fixture")
            .to_bytes();
        let identity: DaemonIdentityV1 =
            serde_json::from_slice(&bytes).expect("desktop control fixture");
        assert_eq!(identity.process, control.process);
        assert_eq!(identity.build, crate::version::SOURCE_COMMIT);
        assert_eq!(identity.version, crate::version::SEMVER);
        let response = sender
            .send_request(
                Request::builder()
                    .method("POST")
                    .uri("/local/v1/shutdown/prepare")
                    .header("Content-Type", "application/json")
                    .body(axum::body::Body::from("{}"))
                    .expect("desktop control fixture"),
            )
            .await
            .expect("desktop control fixture");
        if unsafe { libc::geteuid() } != 0 {
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        let tcp_response = crate::http::router(state)
            .oneshot(
                Request::builder()
                    .uri("/local/v1/identity")
                    .body(axum::body::Body::empty())
                    .expect("desktop control fixture"),
            )
            .await
            .expect("desktop control fixture");
        assert_eq!(tcp_response.status(), StatusCode::NOT_FOUND);
        drop(response);
        drop(sender);
        connection
            .await
            .expect("desktop control fixture")
            .expect("desktop control fixture");
        server.finish().await.expect("desktop control fixture");
    }

    #[test]
    fn protected_runtime_directories_reject_symlinks_and_shared_write_access() {
        let root = tempfile::tempdir_in(std::env::current_dir().expect("desktop control fixture"))
            .expect("desktop control fixture");
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))
            .expect("desktop control fixture");
        let directory = root.path().join("owned");
        std::fs::create_dir(&directory).expect("desktop control fixture");
        assert!(validate_directory(&directory, peer().uid).is_ok());
        let alias = root.path().join("alias");
        std::os::unix::fs::symlink(&directory, &alias).expect("desktop control fixture");
        assert!(validate_directory(&alias, peer().uid).is_err());
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o770))
            .expect("desktop control fixture");
        assert!(validate_directory(&directory, peer().uid).is_err());
    }

    #[tokio::test]
    async fn final_preparation_response_cannot_authorize_after_expiry_or_owner_change() {
        let fence =
            crate::serving_fence::ServingFence::new(ReplicationMonitor::sqlite().metrics_handle());
        let (preparation, mut request) = prepared(&fence, unix_ms() + 30_000).await;
        let mut operation = Some(preparation);
        assert!(validate_preparation(&mut operation, &request, &peer()).is_ok());
        request.owner_capability = "stolen public status".into();
        assert!(validate_preparation(&mut operation, &request, &peer()).is_err());
        request.owner_capability = operation
            .as_ref()
            .expect("desktop control fixture")
            .capability
            .clone();
        let reused = Peer {
            generation: "reused PID".into(),
            ..peer()
        };
        assert!(validate_preparation(&mut operation, &request, &reused).is_err());
        let reconnected = Peer {
            connection_id: "new verified connection".into(),
            ..peer()
        };
        assert!(validate_preparation(&mut operation, &request, &reconnected).is_err());
        operation
            .as_mut()
            .expect("desktop control fixture")
            .peer
            .generation
            .clear();
        let restricted = Peer {
            generation: String::new(),
            ..peer()
        };
        assert!(validate_preparation(&mut operation, &request, &restricted).is_ok());
        let restricted_reconnect = Peer {
            connection_id: "another restricted connection".into(),
            ..restricted.clone()
        };
        assert!(validate_preparation(&mut operation, &request, &restricted_reconnect).is_err());
        operation.as_mut().expect("desktop control fixture").expires = unix_ms() - 1;
        assert_eq!(
            validate_preparation(&mut operation, &request, &restricted)
                .err()
                .expect("desktop control fixture")
                .0,
            StatusCode::GONE
        );
        // The original owner can still cancel a timed-out preparation.
        assert!(owned_preparation(&mut operation, &request, &restricted).is_ok());
        assert!(owned_preparation(&mut operation, &request, &restricted_reconnect).is_err());
    }

    #[tokio::test]
    async fn unknown_or_sqlite_recovery_never_enters_native_downtime() {
        let mut state = crate::http::source_actor_test_state();
        assert!(current_topology(&state).await.is_err());
        assert!(state.cluster.operations().native_desktop_outage().is_none());
        // Startup composes this Local facade without a native storage proof
        // when a configured clustered store selects SQLite recovery.
        state.cluster = crate::cluster::Cluster::local();
        let control = control(PathBuf::new());
        let result = prepare_owned(
            state.clone(),
            context(Arc::clone(&control)),
            peer(),
            ShutdownPrepareRequestV1 {
                schema_version: 1,
                operation_id: uuid::Uuid::new_v4().to_string(),
                operation: Operation::Upgrade,
                process_nonce: control.process.nonce.clone(),
                confirm_interruption: true,
                target_version: Some("0.11.0".into()),
            },
        )
        .await;
        assert!(result.is_err());
        assert!(state.cluster.try_restart_admission().await.is_some());
        assert!(!state.shutdown.is_cancelled());
    }

    /// A real one-voter replicated store with its passive metrics sampler
    /// and serving monitor running, proven ready to serve.
    struct RealSoleVoter {
        root: tempfile::TempDir,
        state: AppState,
        selected: plurx_core::cluster::migration::SelectedStore,
        observation: Arc<crate::StartupObservationHttp>,
        stop: CancellationToken,
        metrics: tokio::task::JoinHandle<()>,
        serving: tokio::task::JoinHandle<()>,
    }

    impl RealSoleVoter {
        async fn start(configured: bool) -> Self {
            let root =
                tempfile::tempdir_in(std::env::current_dir().expect("desktop control fixture"))
                    .expect("desktop control fixture");
            std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))
                .expect("desktop control fixture");
            let data_dir = root.path().join("data");
            std::fs::create_dir_all(&data_dir).expect("desktop control fixture");
            let (config, http) = crate::owned_loopback_config(&data_dir);
            drop(
                plurx_core::store::SqliteStore::open(&config.storage.data_dir.join("plurx.db"))
                    .expect("desktop control fixture"),
            );
            let observation = Arc::new(
                crate::StartupObservationHttp::from_std_listener(http)
                    .expect("desktop control fixture"),
            );
            let selected = Box::pin(
                plurx_core::cluster::migration::select_daemon_store_observing(
                    &config,
                    Some(&crate::cluster::StartupClockAdapter(observation.as_ref())),
                ),
            )
            .await
            .expect("desktop control fixture");
            assert!(matches!(
                selected.backend,
                plurx_core::cluster::migration::SelectedBackend::Replicated
            ));
            let store = &selected.store;
            if configured {
                store
                    .create_user("native-admin", "synthetic test hash", true)
                    .await
                    .expect("desktop control fixture");
            }
            let mut state = AppState::from_selected_store_for_test(
                &config,
                &selected,
                crate::create_dirs_for_config(&config).expect("desktop control fixture"),
            );
            state.clock_observer = observation.observer().await.expect("startup clock owner");
            state
                .cluster
                .test_membership()
                .heartbeat()
                .await
                .expect("desktop control fixture");
            let stop = CancellationToken::new();
            let metrics = tokio::spawn(
                state
                    .cluster
                    .test_replication()
                    .clone()
                    .passive_metrics_loop(stop.clone().cancelled_owned()),
            );
            let serving = tokio::spawn(
                state
                    .cluster
                    .test_fence()
                    .clone()
                    .monitor_loop(stop.clone()),
            );
            tokio::time::timeout(Duration::from_secs(8), async {
                while !state.cluster.test_fence().is_ready() {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("fresh sole-voter serving proof");
            Self {
                root,
                state,
                selected,
                observation,
                stop,
                metrics,
                serving,
            }
        }

        async fn close(self) -> tempfile::TempDir {
            self.stop.cancel();
            self.metrics.await.expect("desktop control fixture");
            self.serving.await.expect("desktop control fixture");
            self.observation.stop_and_drain().await;
            self.selected
                .shutdown()
                .await
                .expect("desktop control fixture");
            self.root
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn native_upgrade_pauses_background_and_waits_for_an_existing_admission() {
        let voter = Box::pin(RealSoleVoter::start(true)).await;
        let state = voter.state.clone();
        let control = control(voter.root.path().to_owned());
        let context = context(Arc::clone(&control));
        let admission = state
            .cluster
            .try_restart_admission()
            .await
            .expect("existing work");
        let request = ShutdownPrepareRequestV1 {
            schema_version: 1,
            operation_id: uuid::Uuid::new_v4().to_string(),
            operation: Operation::Upgrade,
            process_nonce: control.process.nonce.clone(),
            confirm_interruption: true,
            target_version: Some("0.11.0".into()),
        };
        let native_peer = peer();
        let mut preparation = Box::pin(prepare_owned(
            state.clone(),
            Arc::clone(&context),
            native_peer.clone(),
            request,
        ));
        let admissions = state.transcode.admissions();
        tokio::select! {
            result = &mut preparation => panic!("upgrade completed with work still admitted: {:?}", result.err().map(|error| error.2)),
            () = async {
                tokio::time::timeout(Duration::from_secs(8), async {
                    while !admissions.background_paused() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }).await.expect("upgrade pause was announced");
            } => {}
        }
        assert!(state.cluster.try_restart_admission().await.is_none());
        drop(admission);

        let Json(prepared) = tokio::time::timeout(Duration::from_secs(8), preparation)
            .await
            .expect("upgrade resumed automatically")
            .unwrap_or_else(|error| panic!("upgrade preparation: {}", error.2));
        assert!(admissions.background_paused());
        let cancelled = cancel(
            State(state.clone()),
            Extension(context),
            Extension(native_peer),
            Ok(Json(ShutdownCommitRequestV1 {
                schema_version: 1,
                operation_id: prepared.operation_id,
                process_nonce: prepared.process_nonce,
                generation: prepared.generation,
                owner_capability: prepared.owner_capability,
            })),
        )
        .await;
        assert!(cancelled.is_ok());
        tokio::time::timeout(Duration::from_secs(2), async {
            while admissions.background_paused()
                || state.cluster.try_restart_admission().await.is_none()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("cancelling reopens background admission");
        assert!(state.cluster.try_restart_admission().await.is_some());
        drop(state);
        let _root = Box::pin(voter.close()).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn native_sqlite_upgrade_drains_and_writes_a_clean_receipt() {
        let root =
            tempfile::tempdir_in(std::env::current_dir().expect("fixture working directory"))
                .expect("fixture root");
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))
            .expect("protect fixture");
        let mut config = plurx_core::config::Config::default();
        config.storage.data_dir = root.path().join("data");
        config.cluster.credential_key_file = root.path().join("credentials.key");
        let observation = crate::StartupObservationHttp::new(config.server.bind);
        let mut selected = crate::startup_store::StartupStore::open(&config, &observation)
            .await
            .expect("native SQLite startup");
        let prepared = selected.prepare().await.expect("prepare native store");
        prepared
            .store
            .create_user("native-admin", "synthetic test hash", true)
            .await
            .expect("configured installation");
        let state = crate::build_state(
            &config,
            prepared.identity.node_id.clone(),
            prepared.identity.instance_id,
            prepared.credential_key,
            prepared.backup_source,
            prepared.cluster_parts,
            prepared.catalogue,
            prepared.applied,
            prepared.store,
            crate::create_dirs_for_config(&config).expect("native directories"),
            Default::default(),
            Default::default(),
            crate::logbuf::LogBuffers {
                general: Arc::new(crate::logbuf::LogBuffer::new(32)),
                cluster: Arc::new(crate::logbuf::LogBuffer::new(32)),
                sharing: Arc::new(crate::logbuf::LogBuffer::new(32)),
            },
            None,
        );
        assert!(current_topology(&state).await.is_err());
        let admission = state
            .cluster
            .try_restart_admission()
            .await
            .expect("existing work");
        let control = control(root.path().to_owned());
        let context = context(Arc::clone(&control));
        let peer = peer();
        let request = ShutdownPrepareRequestV1 {
            schema_version: 1,
            operation_id: uuid::Uuid::new_v4().to_string(),
            operation: Operation::Upgrade,
            process_nonce: control.process.nonce.clone(),
            confirm_interruption: true,
            target_version: Some("0.11.0".into()),
        };
        let mut preparation = Box::pin(prepare_owned(
            state.clone(),
            Arc::clone(&context),
            peer.clone(),
            request,
        ));
        let admissions = state.transcode.admissions();
        tokio::select! {
            result = &mut preparation => panic!(
                "SQLite upgrade preparation returned before draining: {:?}",
                result.err().map(|error| error.2)
            ),
            () = async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    while !admissions.background_paused() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }).await.expect("native upgrade paused background work");
            } => {}
        }
        assert!(state.cluster.try_restart_admission().await.is_none());
        drop(admission);
        let Json(prepared) = tokio::time::timeout(Duration::from_secs(5), preparation)
            .await
            .expect("native upgrade drain")
            .unwrap_or_else(|error| panic!("native shutdown preparation: {}", error.2));
        let expected_generation = format!(
            "native:{}",
            state.cluster.native_source_boot().expect("native boot")
        );
        assert_eq!(prepared.generation, expected_generation);
        let commit = || ShutdownCommitRequestV1 {
            schema_version: 1,
            operation_id: prepared.operation_id.clone(),
            process_nonce: prepared.process_nonce.clone(),
            generation: prepared.generation.clone(),
            owner_capability: prepared.owner_capability.clone(),
        };
        let receipt_path = root.path().join(format!("{}.json", prepared.operation_id));
        let foreign = Peer {
            connection_id: "different connection".into(),
            ..peer.clone()
        };
        assert!(
            commit_owned(state.clone(), Arc::clone(&context), foreign, commit())
                .await
                .is_err()
        );
        assert!(!state.shutdown.is_cancelled());
        let Json(committed) = commit_owned(state.clone(), context, peer, commit())
            .await
            .unwrap_or_else(|error| panic!("native shutdown commitment: {}", error.2));
        assert!(committed.committed);
        assert!(state.shutdown.is_cancelled());
        assert!(!receipt_path.exists());
        control.record_http_drain(true);
        selected.shutdown().await.expect("actual SQLite close");
        assert!(state.store.count_users().await.is_err());
        control
            .finish(true, ChildrenReapedV1::default())
            .await
            .expect("durable clean receipt");
        let receipt: ShutdownReceiptV1 =
            serde_json::from_slice(&std::fs::read(receipt_path).expect("read receipt"))
                .expect("valid shutdown receipt");
        assert_eq!(receipt.exit_class, ExitClass::Clean);
        assert_eq!(receipt.process, control.process);
        assert_eq!(receipt.generation, expected_generation);
    }

    #[test]
    fn upgrade_drain_reports_admission_and_native_cleanup_blockers() {
        let drain = RestartDrainStatus {
            new_admissions_blocked: true,
            admissions_in_flight: 2,
            expires_at_unix_ms: None,
            drained: false,
        };
        let error = drain_blocker(
            LocalMediaSessions {
                recordings: 2,
                ..LocalMediaSessions::default()
            },
            OwnedWorkInventory::Unknown {
                reason: OwnedWorkUnknown::NativeCleanupUncertain {
                    collector_dropped: false,
                    leader_reap_failed: true,
                    pipe_drain_failed: false,
                    runtime_unavailable: false,
                },
            },
            drain,
        );
        assert!(error.2.contains("2 recordings"));
        assert!(error.2.contains("2 server requests or background jobs"));
        assert!(error
            .2
            .contains("a native media subprocess could not be reaped"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn native_uninitialized_and_configured_sole_voter_commit_real_replicated_store() {
        for configured in [false, true] {
            // The real activation future exceeds the default test stack.
            let voter = Box::pin(RealSoleVoter::start(configured)).await;
            let state = voter.state.clone();
            let control = control(voter.root.path().to_owned());
            let context = context(Arc::clone(&control));
            #[cfg(target_os = "linux")]
            let native_peer = Peer { uid: 0, ..peer() };
            #[cfg(target_os = "macos")]
            let native_peer = peer();
            let request = ShutdownPrepareRequestV1 {
                schema_version: 1,
                operation_id: uuid::Uuid::new_v4().to_string(),
                operation: Operation::Restart,
                process_nonce: control.process.nonce.clone(),
                confirm_interruption: true,
                target_version: None,
            };
            let mut prepared = match Box::pin(prepare_owned(
                state.clone(),
                Arc::clone(&context),
                native_peer.clone(),
                request,
            ))
            .await
            {
                Ok(Json(prepared)) => prepared,
                Err(error) => panic!("real sole-voter preparation: {}", error.2),
            };
            let commit_request = |prepared: &ShutdownPreparedV1| ShutdownCommitRequestV1 {
                schema_version: 1,
                operation_id: prepared.operation_id.clone(),
                process_nonce: prepared.process_nonce.clone(),
                generation: prepared.generation.clone(),
                owner_capability: prepared.owner_capability.clone(),
            };
            if configured {
                let stale_token = context
                    .control
                    .operation
                    .lock()
                    .await
                    .as_ref()
                    .expect("real retained preparation")
                    .token;
                assert!(matches!(
                    state
                        .cluster
                        .operations()
                        .release_restart_claim(&state.node_id)
                        .await,
                    Ok(plurx_core::cluster::membership::ClusterOperationCleanupOutcome::Confirmed)
                ));
                {
                    let operation = context.control.operation.lock().await;
                    let original = operation.as_ref().expect("real retained preparation");
                    let Some(ShutdownOwner::Replicated(lease)) = &original.owner else {
                        panic!("real retained lease");
                    };
                    // The token is still current, so this refusal comes from
                    // reasserting the exactly released durable claim.
                    let error = cluster_operations::require_adaptive_outage_zero(
                        &state,
                        lease.claim(),
                        original.token,
                    )
                    .await
                    .expect_err("a released claim cannot authorize zero");
                    assert!(
                        matches!(
                            &error,
                            crate::http::error::ApiError::Typed {
                                status: StatusCode::CONFLICT,
                                code,
                                ..
                            } if *code
                                == plurx_core::cluster::membership::MembershipError::ClusterOperationPending.code()
                        ),
                        "released claim refusal: {error:?}"
                    );
                }
                // The original prepared response and live local token cannot
                // authorize final commitment after its exact durable release.
                assert!(commit_owned(
                    state.clone(),
                    Arc::clone(&context),
                    native_peer.clone(),
                    commit_request(&prepared),
                )
                .await
                .is_err());
                assert!(!state.shutdown.is_cancelled());
                assert!(
                    state
                        .cluster
                        .operations()
                        .outage_is_current(stale_token)
                        .await
                );
                if let Err(error) = cancel(
                    State(state.clone()),
                    Extension(Arc::clone(&context)),
                    Extension(native_peer.clone()),
                    Ok(Json(commit_request(&prepared))),
                )
                .await
                {
                    panic!("cancelling released real preparation: {}", error.2);
                }
                prepared = match prepare_owned(
                    state.clone(),
                    Arc::clone(&context),
                    native_peer.clone(),
                    ShutdownPrepareRequestV1 {
                        schema_version: 1,
                        operation_id: uuid::Uuid::new_v4().to_string(),
                        operation: Operation::Restart,
                        process_nonce: control.process.nonce.clone(),
                        confirm_interruption: true,
                        target_version: None,
                    },
                )
                .await
                {
                    Ok(Json(prepared)) => prepared,
                    Err(error) => {
                        panic!("real preparation after exact cancellation: {}", error.2)
                    }
                };
                let operation = context.control.operation.lock().await;
                let replacement = operation.as_ref().expect("real replacement preparation");
                let Some(ShutdownOwner::Replicated(lease)) = &replacement.owner else {
                    panic!("real replacement lease");
                };
                // This token came from the actual earlier owner, not a
                // fabricated generation. The replacement must reject it.
                let error = cluster_operations::require_adaptive_outage_zero(
                    &state,
                    lease.claim(),
                    stale_token,
                )
                .await
                .expect_err("a superseded token cannot authorize zero");
                assert!(
                    matches!(
                        &error,
                        crate::http::error::ApiError::Typed {
                            status: StatusCode::CONFLICT,
                            code: "restart_preparation_expired",
                            ..
                        }
                    ),
                    "superseded token refusal: {error:?}"
                );
                assert!(
                    state
                        .cluster
                        .operations()
                        .outage_is_current(replacement.token)
                        .await
                );
                assert!(!state.shutdown.is_cancelled());
            }
            let commit = commit_request(&prepared);
            let operation_id = commit.operation_id.clone();
            let committed =
                match Box::pin(commit_owned(state.clone(), context, native_peer, commit)).await {
                    Ok(Json(committed)) => committed,
                    Err(error) => panic!("real sole-voter commit: {}", error.2),
                };
            assert!(committed.committed);
            assert!(state.shutdown.is_cancelled());
            assert!(state
                .cluster
                .test_fence()
                .try_restart_admission()
                .await
                .is_none());
            // Closing the controller leaves the committed daemon owner alive.
            let root = Box::pin(voter.close()).await;
            control.record_http_drain(true);
            control
                .finish(true, ChildrenReapedV1::default())
                .await
                .expect("desktop control fixture");
            let receipt: ShutdownReceiptV1 = serde_json::from_slice(
                &std::fs::read(root.path().join(format!("{operation_id}.json")))
                    .expect("desktop control fixture"),
            )
            .expect("desktop control fixture");
            assert_eq!(receipt.exit_class, ExitClass::Clean);
        }
    }

    /// openraft answers a write before it republishes `last_applied`. A
    /// sole voter read straight after its own write (the order `commit_owned`
    /// uses after reasserting its lease) or during its writes must still be
    /// in sync: entries the state machine is applying are not replication lag.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sole_voter_stays_in_sync_through_its_own_replicated_writes() {
        const WRITES: usize = 200;
        let voter = Box::pin(RealSoleVoter::start(true)).await;
        let state = &voter.state;
        let done = CancellationToken::new();
        // One task: while the writer awaits each Raft write, the reader samples
        // with that entry in flight; the Raft core runs on the other worker.
        let writes = async {
            let _done = done.clone().drop_guard();
            for round in 0..WRITES {
                state
                    .store
                    .put_setting("desktop-control-in-sync-regression", &round.to_string())
                    .await
                    .expect("real replicated write");
                let status = state.cluster.replication_status().await;
                assert_eq!(
                    status.health,
                    ReplicationHealth::InSync,
                    "read after write {round}: {}",
                    status.explanation
                );
            }
        };
        let reads = async {
            let mut concurrent_reads = 0_usize;
            while !done.is_cancelled() {
                let status = state.cluster.replication_status().await;
                assert_eq!(
                    status.health,
                    ReplicationHealth::InSync,
                    "read during writes: {}",
                    status.explanation
                );
                concurrent_reads += 1;
                tokio::task::yield_now().await;
            }
            concurrent_reads
        };
        let ((), concurrent_reads) = tokio::join!(writes, reads);
        assert!(concurrent_reads > 0);
        voter.close().await;
    }

    #[test]
    fn failed_http_drain_and_store_close_are_never_clean_exit_authority() {
        assert_eq!(classify_exit(true, true), ExitClass::Clean);
        assert_eq!(classify_exit(false, true), ExitClass::DrainFailed);
        assert_eq!(classify_exit(true, false), ExitClass::StoreFailed);
        assert_eq!(classify_exit(false, false), ExitClass::Unclean);
    }

    #[tokio::test]
    async fn committed_shutdown_writes_exact_durable_receipt_only_after_store_close() {
        // HOME is private on native installs; temporary test roots are often
        // below a system-writable /tmp and deliberately fail path policy.
        // Use the test-owned working directory, whose ancestors are protected.
        let dir = tempfile::tempdir_in(std::env::current_dir().expect("desktop control fixture"))
            .expect("desktop control fixture");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
            .expect("desktop control fixture");
        let control = control(dir.path().to_owned());
        let fence =
            crate::serving_fence::ServingFence::new(ReplicationMonitor::sqlite().metrics_handle());
        let (mut preparation, _) = prepared(&fence, unix_ms() + 30_000).await;
        preparation.committed = true;
        let operation_id = preparation.operation_id.clone();
        *control.operation.lock().await = Some(preparation);
        control.record_http_drain(true);
        control
            .finish(true, ChildrenReapedV1::default())
            .await
            .expect("desktop control fixture");
        let receipt: ShutdownReceiptV1 = serde_json::from_slice(
            &std::fs::read(dir.path().join(format!("{operation_id}.json")))
                .expect("desktop control fixture"),
        )
        .expect("desktop control fixture");
        assert_eq!(receipt.process, control.process);
        assert_eq!(receipt.exit_class, ExitClass::Clean);
        // Older controllers parse every clean receipt: no new field in it.
        assert_eq!(receipt.children_reaped, None);
        assert!(control
            .finish(false, ChildrenReapedV1::default())
            .await
            .is_err());
        let read = || -> ShutdownReceiptV1 {
            serde_json::from_slice(
                &std::fs::read(dir.path().join(format!("{operation_id}.json")))
                    .expect("desktop control fixture"),
            )
            .expect("desktop control fixture")
        };
        assert_eq!(read().exit_class, ExitClass::StoreFailed);
        // A child that outlived the reap makes an otherwise clean exit unclean,
        // and the receipt names it for the installer's refusal.
        let survivor = ChildrenReapedV1 {
            ended: 1,
            survivors: vec![NamedProcessV1 {
                pid: 4012,
                name: "ffmpeg".into(),
            }],
        };
        assert!(control.finish(true, survivor.clone()).await.is_err());
        let receipt = read();
        assert_eq!(receipt.exit_class, ExitClass::Unclean);
        assert_eq!(receipt.children_reaped, Some(survivor));
    }
}
