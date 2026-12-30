//! Native desktop listener, kernel peer identity and durable shutdown receipts.
use std::future::Future;
#[cfg(target_os = "macos")]
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{ensure, Context};
use axum::{extract::Extension, Router};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use plurx_desktop_control::descendants::{self, ChildJournal};
use plurx_desktop_control::protocol::{
    ChildrenReapedV1, ExitClass, NamedProcessV1, ProcessIdentityV1, ShutdownReceiptV1,
    SupervisorIdentityV1, SupervisorKind,
};
use tokio::net::{UnixListener, UnixStream};
use tokio_util::sync::CancellationToken;

// Keep daemon boot callers on the existing name while the application moves.
pub use crate::http::desktop_control::DesktopControl;

const IPC_DRAIN: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub(crate) struct Peer {
    pub(crate) uid: u32,
    pub(crate) pid: u32,
    pub(crate) generation: String,
    pub(crate) connection_id: String,
}
impl Peer {
    pub(crate) fn from_socket(socket: &UnixStream) -> anyhow::Result<Self> {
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
    pub(crate) fn current(&self) -> bool {
        self.generation.is_empty()
            || process_generation(self.pid).is_ok_and(|generation| generation == self.generation)
    }
    pub(crate) fn native_owner(&self, owner: u32) -> bool {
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

pub(crate) struct NativeDesktopControl {
    pub(crate) installation_id: String,
    socket: PathBuf,
    receipts: PathBuf,
    pub(crate) process: ProcessIdentityV1,
    pub(crate) supervisor: SupervisorIdentityV1,
    http_drained: AtomicBool,
    auxiliary_drained: AtomicBool,
}
/// Whether this process confined the launch lock its wrapper named.
static LAUNCH_LOCK_CONFINED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// The wrapper's shared launch lock stands for this daemon process alone, but
/// it arrives inheritable so it could cross the wrapper's exec. Mark it
/// close-on-exec before any thread or child exists; otherwise every media
/// child shares the lock and can refuse the installation that follows a clean
/// stop. A wrapper from before the descriptor was named leaves nothing to
/// confine; `from_environment` reports that once logging exists.
pub fn confine_launch_lock() -> anyhow::Result<()> {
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
pub async fn end_children() -> ChildrenReapedV1 {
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

impl NativeDesktopControl {
    pub(crate) fn from_environment() -> anyhow::Result<Option<Self>> {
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
        Ok(Some(Self {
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
            http_drained: AtomicBool::new(false),
            auxiliary_drained: AtomicBool::new(true),
        }))
    }

    pub(crate) fn record_http_drain(&self, clean: bool) {
        self.http_drained.store(clean, Ordering::Release);
    }
    pub(crate) fn record_auxiliary_failure(&self) {
        self.auxiliary_drained.store(false, Ordering::Release);
    }

    /// Called after the selected store has closed, before run() can return.
    /// An interrupted/failed fsync propagates failure, never a clean receipt.
    pub(crate) fn finish(
        &self,
        operation_id: &str,
        generation: &str,
        store_closed: bool,
        children: ChildrenReapedV1,
    ) -> anyhow::Result<()> {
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
            operation_id: operation_id.to_owned(),
            process: self.process.clone(),
            generation: generation.to_owned(),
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
        &self,
        application: impl Future<Output = anyhow::Result<Router>> + Send,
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
        let app = application.await?;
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
#[cfg(test)]
impl NativeDesktopControl {
    pub(crate) fn fixture(
        receipts: PathBuf,
        process: ProcessIdentityV1,
        supervisor: SupervisorIdentityV1,
    ) -> Self {
        Self {
            installation_id: uuid::Uuid::new_v4().to_string(),
            socket: receipts.join("socket"),
            receipts,
            process,
            supervisor,
            http_drained: AtomicBool::new(false),
            auxiliary_drained: AtomicBool::new(true),
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn socket_for_test(&self) -> &Path {
        &self.socket
    }
}

pub(crate) fn random_capability() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}
pub(crate) fn classify_exit(http_drained: bool, store_closed: bool) -> ExitClass {
    match (http_drained, store_closed) {
        (true, true) => ExitClass::Clean,
        (false, true) => ExitClass::DrainFailed,
        (true, false) => ExitClass::StoreFailed,
        (false, false) => ExitClass::Unclean,
    }
}
pub(crate) fn validate_directory(path: &Path, owner: u32) -> anyhow::Result<()> {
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
pub(crate) fn process_generation(pid: u32) -> anyhow::Result<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    // comm may contain spaces and parentheses; the last ')' terminates it.
    stat.rsplit_once(')')
        .and_then(|(_, fields)| fields.split_whitespace().nth(19))
        .map(str::to_owned)
        .context("invalid process start generation")
}
#[cfg(target_os = "macos")]
pub(crate) fn process_generation(pid: u32) -> anyhow::Result<String> {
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
