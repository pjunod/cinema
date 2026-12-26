//! Controller commands and immutable-worker orchestration shared by both native UIs.
use crate::{
    installation::*,
    ipc::BoundDaemon,
    native, package, process,
    protocol::*,
    secure_fs, supervisor,
    transaction::{self, JournalV1, Phase, TransactionStore},
    update::{self, ApiCacheV1, PublicReleaseClient},
    Error, Result,
};
use std::{
    ffi::OsStr,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub fn require_owner(i: &InstallationV1) -> Result<()> {
    if native_uid() != i.owner_uid {
        return Err(Error::new(
            ErrorCode::AuthorizationRequired,
            "native installation authority is required; use the narrow installed polkit helper",
        ));
    }
    i.managed()
}
pub fn inspection_unavailable(e: &Error) -> bool {
    matches!(e.os_error, Some(libc::EACCES | libc::EPERM))
        || matches!(
            e.code,
            ErrorCode::AuthorizationRequired | ErrorCode::AuthorizationDenied
        )
}
pub fn status(i: &InstallationV1) -> Result<ControlResultV1> {
    let active = crate::progress::for_installation(i)?;
    let transaction_id = active
        .filter(|j| !matches!(j.phase, Phase::Committed | Phase::Cancelled))
        .map(|j| j.transaction_id);
    let mut o = match supervisor::observe(i) {
        Ok(o) => o,
        Err(e) if inspection_unavailable(&e) => return Ok(ControlResultV1::Status {
            installation_id: i.installation_id.clone(),
            service_state: ServiceState::Unknown,
            version: Some(i.current_version.clone()),
            browser_origin: i.browser_origin.clone(),
            server_startup: StartupStateV1 {
                state: StartupState::Unknown,
                detail: Some(
                    "Native process inspection requires authorization; service health is not known"
                        .into(),
                ),
            },
            tray_startup: tray_startup(i)?,
            transaction_id,
        }),
        Err(e) => return Err(e),
    };
    let mut browser = i.browser_origin.clone();
    let mut version = Some(i.current_version.clone());
    if o.process.is_some() {
        match BoundDaemon::connect(i) {
            Ok(bound) => {
                o.state = if bound.identity.ready {
                    ServiceState::Running
                } else {
                    ServiceState::Starting
                };
                browser = bound.identity.browser_origin;
                version = Some(bound.identity.version);
            }
            Err(e) if inspection_unavailable(&e) => {
                o.state = ServiceState::Unknown;
                o.startup.detail = Some(
                    "Native process inspection requires authorization; health is unknown".into(),
                );
            }
            Err(_) => o.state = ServiceState::Unhealthy,
        }
    }

    Ok(ControlResultV1::Status {
        installation_id: i.installation_id.clone(),
        service_state: o.state,
        version,
        browser_origin: browser,
        server_startup: o.startup,
        tray_startup: tray_startup(i)?,
        transaction_id,
    })
}
pub fn startup(i: &InstallationV1) -> Result<ControlResultV1> {
    Ok(ControlResultV1::Startup {
        server: supervisor::observe(i)?.startup,
        tray: tray_startup(i)?,
    })
}
pub fn tray_startup(i: &InstallationV1) -> Result<StartupStateV1> {
    if i.method == InstallMethod::MacosNative {
        return Ok(StartupStateV1 {
            state: StartupState::Unknown,
            detail: Some("Native app reports SMAppService approval/registration directly".into()),
        });
    }
    if !i.desktop_installed {
        return Ok(StartupStateV1 {
            state: StartupState::Disabled,
            detail: Some("Desktop companion is not installed; server remains headless".into()),
        });
    }
    let xdg = std::env::var_os("XDG_CONFIG_HOME");
    let home = std::env::var_os("HOME");
    let local = tray_config_home(xdg.as_deref(), home.as_deref(), false)?
        .map(|base| base.join("autostart").join(TRAY_ENTRY));
    read_tray_startup(
        local.as_deref(),
        Path::new("/etc/xdg/autostart/tv.plurx.Server-autostart.desktop"),
    )
}
const TRAY_ENTRY: &str = "tv.plurx.Server-autostart.desktop";
fn tray_config_home(
    xdg: Option<&OsStr>,
    home: Option<&OsStr>,
    writing: bool,
) -> Result<Option<PathBuf>> {
    let absolute = |value: &OsStr| {
        value
            .to_str()
            .filter(|text| !text.contains('\0'))
            .and_then(|text| {
                let path = Path::new(text);
                path.is_absolute().then(|| path.to_path_buf())
            })
    };
    if let Some(value) = xdg {
        if let Some(path) = absolute(value) {
            return Ok(Some(path));
        }
        if writing {
            return Err(Error::new(ErrorCode::PolicyConflict,
                "set XDG_CONFIG_HOME must be an absolute valid path; no fallback preference was written"));
        }
    }
    if let Some(path) = home.and_then(absolute) {
        return Ok(Some(path.join(".config")));
    }
    if writing {
        return Err(Error::new(
            ErrorCode::PolicyConflict,
            "an absolute HOME is required when XDG_CONFIG_HOME is unset",
        ));
    }
    Ok(None)
}
fn read_tray_startup(local: Option<&Path>, system: &Path) -> Result<StartupStateV1> {
    let file = match local {
        Some(path) => match std::fs::symlink_metadata(path) {
            Ok(_) => path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => system,
            Err(error) => return Err(error.into()),
        },
        None => system,
    };
    let parent = secure_fs::open_dir(
        file.parent()
            .ok_or_else(|| Error::new(ErrorCode::Io, "autostart parent"))?,
        native_uid(),
    )?;
    let bytes = parent.read(TRAY_ENTRY, 65536)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| Error::new(ErrorCode::PolicyConflict, "autostart entry is not UTF8"))?;
    Ok(StartupStateV1::new(
        if text.lines().any(|line| line.trim() == "Hidden=true") {
            StartupState::Disabled
        } else {
            StartupState::Enabled
        },
    ))
}
fn write_tray_startup(config_home: &Path, enabled: bool) -> Result<()> {
    let dir = config_home.join("autostart");
    std::fs::create_dir_all(&dir)?;
    let target = secure_fs::open_dir(&dir, native_uid())?;
    let content = format!("[Desktop Entry]\nType=Application\nName=Plurx Server\nExec=/usr/bin/plurx-tray --autostart\nHidden={}\nX-GNOME-Autostart-enabled={}\n", !enabled, enabled);
    target.write(TRAY_ENTRY, content.as_bytes(), 0o600)
}

pub fn set_tray(i: &InstallationV1, enabled: bool) -> Result<ControlResultV1> {
    if i.method == InstallMethod::MacosNative {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "use native SMAppService; controller never overrides macOS login-item approval",
        ));
    }
    if native_uid() == 0 || !i.desktop_installed {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "tray login is a graphical user's preference, not a root/server policy",
        ));
    }
    let xdg = std::env::var_os("XDG_CONFIG_HOME");
    let home = std::env::var_os("HOME");
    let config_home = tray_config_home(xdg.as_deref(), home.as_deref(), true)?
        .ok_or_else(|| Error::new(ErrorCode::PolicyConflict, "tray config path unavailable"))?;
    write_tray_startup(&config_home, enabled)?;
    startup(i)
}
pub fn lifecycle(i: &InstallationV1, operation: Operation) -> Result<ControlResultV1> {
    require_owner(i)?;
    let store = TransactionStore::locked(i)?;
    if operation == Operation::Start {
        // A journal that wants the server running stays until it is.
        store.settle_unchanged(i, false)?;
        if let Some(j) = store.active()?.filter(|j| !j.terminal()) {
            if !transaction::starts_unchanged(i, &j) {
                return Err(Error::new(
                    ErrorCode::RecoveryRequired,
                    transaction::recovery_message(
                        i,
                        &j,
                        "unresolved transaction holds startup; run explicit recovery".into(),
                    ),
                ));
            }
            // Never start files that are not the ones the journal stopped.
            transaction::verify_unchanged(i, &store, &j)?;
        }
        let after = supervisor::start(i)?;
        store.settle_unchanged(i, after.process.is_some())?;
        return Ok(ControlResultV1::Operation {
            operation,
            service_state: after.state,
        });
    }
    if !matches!(operation, Operation::Stop | Operation::Restart) {
        return Err(Error::new(
            ErrorCode::InvalidRequest,
            "invalid lifecycle operation",
        ));
    }
    let mut j = store.create(i, operation, None)?;
    let result: Result<ControlResultV1> = (|| {
        transaction::stop_clean(i, &store, &mut j)?;
        if operation == Operation::Restart {
            j.transition(Phase::Restoring)?;
            authorize_start(&store, &mut j)?;
            supervisor::start(i)?;
            wait_ready(i, &j, None)?;
        }
        j.transition(Phase::Committed)?;
        j.start_permit_expires = None;
        store.save(&j)?;
        Ok(ControlResultV1::Operation {
            operation,
            service_state: supervisor::observe(i)?.state,
        })
    })();
    if let Err(e) = &result {
        record_start_failure(i, &store, &mut j, e)?;
    }
    result
}
pub(crate) fn authorize_start(store: &TransactionStore, j: &mut JournalV1) -> Result<()> {
    let me = process::inspect(std::process::id())?;
    j.worker_pid = Some(me.pid);
    j.worker_generation = Some(me.generation);
    // The permit covers the whole wait it authorizes. The guard also requires
    // this worker to be alive, and every end of the wait withdraws the permit.
    j.start_permit_expires = Some(crate::unix_time()?.saturating_add(STARTING_WAIT.as_secs() + 30));
    store.save(j)
}
/// What an authenticated daemon's identity says about the start being waited for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Readiness {
    Ready,
    /// The expected daemon, still starting.
    Starting(&'static str),
    /// Not the daemon this start was for. Waiting cannot change that.
    Wrong(&'static str),
}
/// Identity is already authenticated by BoundDaemon; readiness additionally pins
/// source/version and the pre-stop node rather than trusting systemctl's exit.
fn readiness(
    expected_version: &str,
    expected_commit: Option<&str>,
    expected_node: Option<&str>,
    id: &DaemonIdentityV1,
) -> Readiness {
    if id.version != expected_version {
        Readiness::Wrong("authenticated daemon reports a different version")
    } else if expected_commit.is_some_and(|commit| id.build != commit) {
        Readiness::Wrong("authenticated daemon reports a different build")
    } else if expected_node.is_some_and(|node| id.node_id != node) {
        Readiness::Wrong("authenticated daemon reports a different node")
    } else if !id.ready {
        Readiness::Starting("authenticated daemon matches the expected identity but is not ready; check /readyz and the daemon log, then retry recovery once the daemon is ready")
    } else {
        Readiness::Ready
    }
}
#[cfg(test)]
pub(crate) fn readiness_matches(
    i: &InstallationV1,
    j: &JournalV1,
    id: &DaemonIdentityV1,
    expected_commit: Option<&str>,
) -> bool {
    readiness(
        &i.current_version,
        expected_commit,
        j.expected_node_id.as_deref(),
        id,
    ) == Readiness::Ready
}

/// Every start gets this long, whatever is observed meanwhile: launchd or
/// systemd may take a moment to show the process, and may start it twice.
const READY_WAIT: Duration = Duration::from_secs(60);
/// A daemon that is still alive and still starting is given this long in all.
/// Startup validates encoders and media pipelines before it listens. That is
/// under a minute on an idle machine and several on one busy with other work,
/// so elapsed time alone says nothing about whether the start failed.
const STARTING_WAIT: Duration = Duration::from_secs(600);
const STARTING_NOTICE: Duration = Duration::from_secs(30);

/// One look at a start that is not ready yet.
#[derive(Debug, Clone, PartialEq, Eq)]
enum StartView {
    /// The supervisor's process, with nothing yet showing it is the wrong one.
    Alive(process::KernelProcess),
    /// The supervisor has no process.
    Gone,
    /// The supervisor's process is not the daemon this start was for.
    Wrong,
    /// The supervisor could not be asked this time.
    Unknown,
}
#[derive(Debug, Clone, PartialEq, Eq)]
enum StartVerdict {
    Wait,
    /// Stop waiting; the reason, when the last look does not already give it.
    GiveUp(Option<String>),
}
/// Decides how long an unready start is waited for. After `READY_WAIT` only
/// the process then starting is followed: the wait ends when it exits, when it
/// proves to be the wrong daemon, or at `STARTING_WAIT`.
#[derive(Debug, Default)]
struct StartWait {
    /// What the last answered look inside `READY_WAIT` showed.
    seen: Option<process::KernelProcess>,
    followed: Option<process::KernelProcess>,
}
impl StartWait {
    fn after(&mut self, elapsed: Duration, view: StartView) -> StartVerdict {
        if elapsed < READY_WAIT {
            match view {
                StartView::Alive(now) => self.seen = Some(now),
                StartView::Gone | StartView::Wrong => self.seen = None,
                StartView::Unknown => (),
            }
            return StartVerdict::Wait;
        }
        if elapsed >= STARTING_WAIT {
            return StartVerdict::GiveUp(Some(format!(
                "the server was still starting after {} s",
                STARTING_WAIT.as_secs()
            )));
        }
        match (view, &self.followed) {
            (StartView::Alive(now), Some(followed)) if now == *followed => StartVerdict::Wait,
            (StartView::Alive(now), None) => {
                self.followed = Some(now);
                StartVerdict::Wait
            }
            (StartView::Alive(_) | StartView::Gone, Some(followed)) => {
                StartVerdict::GiveUp(Some(format!(
                    "the server process {} ended before it became ready",
                    followed.pid
                )))
            }
            // One unanswered query, as a busy machine gives, decides nothing
            // while the last answer showed a process.
            (StartView::Unknown, followed) if followed.is_some() || self.seen.is_some() => {
                StartVerdict::Wait
            }
            (StartView::Gone | StartView::Wrong | StartView::Unknown, _) => {
                StartVerdict::GiveUp(None)
            }
        }
    }
}
/// A daemon that cannot be bound is not reachable yet, unless the refusal says
/// the socket or its peer is not the supervisor's process.
fn view_after_refusal(view: StartView, refusal: &Error) -> StartView {
    if refusal.code == ErrorCode::IdentityMismatch && matches!(view, StartView::Alive(_)) {
        StartView::Wrong
    } else {
        view
    }
}

pub(crate) fn wait_ready(
    i: &InstallationV1,
    j: &JournalV1,
    expected_commit: Option<&str>,
) -> Result<()> {
    wait_bound_ready(i, j, expected_commit).map(drop)
}

fn wait_bound_ready(
    i: &InstallationV1,
    j: &JournalV1,
    expected_commit: Option<&str>,
) -> Result<BoundDaemon> {
    let started = Instant::now();
    let mut wait = StartWait::default();
    let mut noticed = READY_WAIT;
    loop {
        let unverified = |error: &Error| {
            format!(
                "could not verify the daemon through native control: {}",
                error.message
            )
        };
        let (view, detail) = match supervisor::observe(i) {
            Err(error) => (StartView::Unknown, unverified(&error)),
            Ok(observed) => {
                let view = observed
                    .process
                    .clone()
                    .map_or(StartView::Gone, StartView::Alive);
                match BoundDaemon::connect_observed(i, observed) {
                    Ok(bound) => match readiness(
                        &i.current_version,
                        expected_commit,
                        j.expected_node_id.as_deref(),
                        &bound.identity,
                    ) {
                        Readiness::Ready => return Ok(bound),
                        Readiness::Starting(problem) => (view, problem.to_string()),
                        Readiness::Wrong(problem) => (StartView::Wrong, problem.to_string()),
                    },
                    Err(error) => (view_after_refusal(view, &error), unverified(&error)),
                }
            }
        };
        let elapsed = started.elapsed();
        if let StartVerdict::GiveUp(reason) = wait.after(elapsed, view) {
            let detail = match reason {
                Some(reason) => format!("{reason}; {detail}"),
                None => detail,
            };
            return Err(supervisor::explain_failed_start(i, detail));
        }
        if let Some(followed) = wait.followed.as_ref().filter(|_| elapsed >= noticed) {
            // The only output of a wait that can last minutes; stdout carries
            // the response. Whoever was reading may be gone, and the wait goes on.
            let _ = writeln!(
                std::io::stderr(),
                "The server is still starting (process {}, {} s so far); waiting for it to become ready.",
                followed.pid,
                elapsed.as_secs()
            );
            noticed = elapsed + STARTING_NOTICE;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}
/// A restart replaces nothing, so once its new daemon is up there is nothing to
/// recover, however long it takes to become ready. An open journal would hold
/// every later operation and the tray's controls. With no daemon the journal
/// stays open: it is the only record that the server should be running.
fn restart_is_over(j: &JournalV1, observed: &supervisor::Observation) -> bool {
    j.operation == Operation::Restart && j.phase == Phase::Restoring && observed.process.is_some()
}
fn record_start_failure(
    i: &InstallationV1,
    store: &TransactionStore,
    j: &mut JournalV1,
    e: &Error,
) -> Result<()> {
    if supervisor::observe(i).is_ok_and(|observed| restart_is_over(j, &observed)) {
        j.transition(Phase::Committed)?;
    }
    record_failure(store, j, e)
}
pub(crate) fn record_failure(store: &TransactionStore, j: &mut JournalV1, e: &Error) -> Result<()> {
    j.detail = Some(e.message.clone());
    // Preserve the write-ahead phase so recovery can distinguish an unchanged
    // installation from a partial package or native promotion.
    if j.phase == Phase::Prepared {
        j.transition(Phase::Cancelled)?;
    }
    j.start_permit_expires = None;
    store.save(j)
}
pub fn update_status(i: &InstallationV1, id: Option<&str>) -> Result<ControlResultV1> {
    if let Some(id) = id {
        uuid::Uuid::parse_str(id)
            .map_err(|_| Error::new(ErrorCode::InvalidRequest, "invalid transaction UUID"))?;
    }
    let j = crate::progress::for_installation(i)?;
    if id.is_some_and(|id| j.as_ref().is_none_or(|j| j.transaction_id != id)) {
        return Err(Error::new(
            ErrorCode::Unavailable,
            "requested transaction is not the current public progress snapshot",
        ));
    }
    Ok(match j {
        None => update_result(UpdateState::Idle, None, None, None),
        Some(j) => {
            // A server restart that ended only outlasted its wait; an upgrade
            // that failed and still committed keeps its caveat.
            let needs_inspection =
                j.failed && (j.phase != Phase::Committed || j.target_version.is_some());
            let detail = needs_inspection.then(|| {
                "Operation requires inspection; \
                 authorized recovery CLI provides private diagnostics"
                    .into()
            });
            update_result(j.state(), j.target_version, Some(j.transaction_id), detail)
        }
    })
}
fn update_result(
    state: UpdateState,
    version: Option<String>,
    transaction_id: Option<String>,
    detail: Option<String>,
) -> ControlResultV1 {
    ControlResultV1::Update {
        state,
        version,
        transaction_id,
        detail,
    }
}
pub fn check_updates(i: &InstallationV1) -> Result<ControlResultV1> {
    require_owner(i)?;
    // Fail closed before network traffic if production authentication is unprovisioned.
    if update::production_keys()?.is_empty() {
        return Err(Error::new(ErrorCode::UntrustedUpdate, "release owner must provision production update verification keys/signing workflow before in-app upgrades"));
    }
    let store = TransactionStore::locked(i)?;
    let client = PublicReleaseClient::new()?;
    let mut cache: ApiCacheV1 = match store.root.json("github-api-cache.json") {
        Ok(c) => c,
        Err(e) if e.os_error == Some(libc::ENOENT) => ApiCacheV1::default(),
        Err(e) => return Err(e),
    };
    let discovered = client.discover(&mut cache, crate::unix_time()?);
    store.root.write_json("github-api-cache.json", &cache)?;
    let ledger = store.ledger()?;
    for version in discovered? {
        if semver::Version::parse(&version).ok() <= semver::Version::parse(&i.current_version).ok()
        {
            continue;
        }
        // A release is offered ONLY after its signature, upgrade path and full cohort are verified.
        let (candidate, _, _) = client.manifest(&version, i, &ledger, crate::unix_time()?)?;
        store.accept(&candidate)?;
        return Ok(update_result(
            UpdateState::Available,
            Some(version),
            None,
            Some(candidate.manifest().release_notes_url.clone()),
        ));
    }
    Ok(update_result(
        UpdateState::Idle,
        None,
        None,
        Some("No compatible stable release".into()),
    ))
}
pub fn prepare_update(i: &InstallationV1, version: &str) -> Result<ControlResultV1> {
    require_owner(i)?;
    let store = TransactionStore::locked(i)?;
    let client = PublicReleaseClient::new()?;
    let (candidate, bytes, signature) =
        client.manifest(version, i, &store.ledger()?, crate::unix_time()?)?;
    let mut j = store.create(i, Operation::Upgrade, Some(&candidate))?;
    let result: Result<ControlResultV1> = (|| {
        let dir = store.dir(&j.transaction_id)?;
        dir.write(update::MANIFEST_NAME, &bytes, 0o400)?;
        dir.write(update::SIGNATURE_NAME, &signature, 0o400)?;
        ensure_space(
            &i.paths.state,
            update::select_cohort(&candidate, i)?
                .iter()
                .map(|a| a.size)
                .sum::<u64>()
                .saturating_mul(4)
                .saturating_add(512 * 1024 * 1024),
        )?;
        client.stage(&candidate, i, &dir)?;
        if i.method != InstallMethod::MacosNative {
            let plan = package::preflight(i, &candidate, &store, &j)?;
            j.package_inventory_before = Some(package::inventory(i, &plan.packages)?);
        } else {
            let asset = update::select_cohort(&candidate, i)?[0];
            let extracted_path = i
                .paths
                .state
                .join("transactions")
                .join(&j.transaction_id)
                .join("extracted");
            dir.child("extracted", true)?;
            update::extract_archive(
                dir.open(&asset.name)?,
                &extracted_path,
                asset.size.saturating_mul(8).min(32 * 1024 * 1024 * 1024),
            )?;
            let package_root = native::archive_package_root(&extracted_path, asset, version)?;
            native::verify_closure(&package_root, version)?;
        }
        store.accept(&candidate)?;
        store.save(&j)?;
        Ok(update_result(
            UpdateState::Prepared,
            Some(version.into()),
            Some(j.transaction_id.clone()),
            None,
        ))
    })();
    if let Err(e) = &result {
        j.transition(Phase::Cancelled)?;
        j.detail = Some(e.message.clone());
        store.save(&j)?;
    }
    result
}
fn ensure_space(path: &Path, required: u64) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let p = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| Error::new(ErrorCode::InvalidInstallation, "NUL in storage path"))?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(p.as_ptr(), &mut stat) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let available = (stat.f_bavail as u128) * (stat.f_frsize as u128);
    if available < required as u128 {
        return Err(Error::new(
            ErrorCode::Unavailable,
            "insufficient free space for complete stage, retained artifacts and recovery capsule",
        ));
    }
    Ok(())
}
#[allow(
    clippy::disallowed_methods,
    reason = "Immutable detached updater must survive UI and daemon replacement without daemon activity/store ownership"
)]
pub fn apply_update(i: &InstallationV1, id: &str) -> Result<ControlResultV1> {
    require_owner(i)?;
    let store = TransactionStore::locked(i)?;
    let mut j = store.load(id)?;
    if j.phase != Phase::Prepared || j.operation != Operation::Upgrade {
        return Err(Error::new(
            ErrorCode::InvalidRequest,
            "only a prepared upgrade can be applied",
        ));
    }
    transaction::reverify_candidate(i, &store, &j)?;
    if j.worker_pid
        .zip(j.worker_generation.as_deref())
        .is_some_and(|(pid, g)| process::inspect(pid).is_ok_and(|p| p.generation == g))
    {
        return Err(Error::new(
            ErrorCode::Busy,
            "prepared transaction already has a live worker",
        ));
    }
    let worker_source = if i.method == InstallMethod::MacosNative {
        i.paths.state.join("plurx-update-worker")
    } else {
        "/usr/lib/plurx-control/plurx-update-worker".into()
    };
    let capsule = transaction::seal_worker(i, &store, &mut j, &worker_source)?;
    // Detach from UI lifetime; ownership and publication remain in the locked journal.
    let mut command = Command::new(capsule);
    command
        .args(["--transaction", id])
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    use std::os::unix::process::CommandExt;
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command.spawn()?;
    let worker = process::inspect(child.id())?;
    j.worker_pid = Some(worker.pid);
    j.worker_generation = Some(worker.generation);
    store.save(&j)?;
    Ok(update_result(
        UpdateState::WaitingForIdle,
        j.target_version,
        Some(id.into()),
        Some("Independent immutable worker launched; poll updates status".into()),
    ))
}
pub fn cancel_update(i: &InstallationV1, id: &str) -> Result<ControlResultV1> {
    require_owner(i)?;
    let store = TransactionStore::locked(i)?;
    let mut j = store.load(id)?;
    if j.phase != Phase::Prepared {
        return Err(Error::new(
            ErrorCode::UnsafeShutdown,
            "cancellation cannot release a committed shutdown fence",
        ));
    }
    j.transition(Phase::Cancelled)?;
    store.save(&j)?;
    Ok(update_result(
        UpdateState::Cancelled,
        j.target_version,
        Some(id.into()),
        None,
    ))
}
pub fn run_worker(i: &InstallationV1, id: &str) -> Result<()> {
    require_owner(i)?;
    let until = Instant::now() + Duration::from_secs(10);
    let store = loop {
        match TransactionStore::locked(i) {
            Ok(s) => break s,
            Err(e) if e.code == ErrorCode::Busy && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(50))
            }
            Err(e) => return Err(e),
        }
    };
    let mut j = store.load(id)?;
    if j.phase != Phase::Prepared || j.operation != Operation::Upgrade {
        return Err(Error::new(
            ErrorCode::RecoveryRequired,
            "worker requires exact prepared approved upgrade",
        ));
    }
    transaction::verify_capsule(&store, &j)?;
    let me = process::inspect(std::process::id())?;
    if j.worker_pid != Some(me.pid) || j.worker_generation.as_deref() != Some(&me.generation) {
        return Err(Error::new(
            ErrorCode::IdentityMismatch,
            "worker handoff is not bound to this exact process generation",
        ));
    }
    j.worker_pid = Some(me.pid);
    j.worker_generation = Some(me.generation);
    store.save(&j)?;
    let result = perform_update(i, &store, &mut j);
    if let Err(e) = &result {
        record_failure(&store, &mut j, e)?;
    }
    result
}
fn perform_update(i: &InstallationV1, store: &TransactionStore, j: &mut JournalV1) -> Result<()> {
    let candidate = transaction::reverify_candidate(i, store, j)?;
    let package_plan = if i.method != InstallMethod::MacosNative {
        let p = package::preflight(i, &candidate, store, j)?;
        if j.package_inventory_before.as_deref() != Some(&package::inventory(i, &p.packages)?) {
            return Err(Error::new(
                ErrorCode::PolicyConflict,
                "package inventory changed after preparation",
            ));
        }
        Some(p)
    } else {
        None
    };
    transaction::stop_clean(i, store, j)?;
    let install_lock = crate::launch_lock::acquire_for_installation(i)?;
    if !supervisor::observe(i)?.stopped() {
        return Err(Error::new(
            ErrorCode::PolicyConflict,
            "external daemon/wrapper startup raced installation; no replacement attempted",
        ));
    }
    transaction::revalidate_policy(i, j)?;
    // Independent trusted bytes recheck immediately before installation. No network beyond this fence.
    transaction::reverify_candidate(i, store, j)?;
    if package_plan.is_some() {
        if let Err(error) = crate::package_locks::check(i) {
            if error.code == ErrorCode::Busy {
                // No manager has been invoked and no bytes changed. Restore only
                // the verified old release and exactly the initial running state.
                j.transition(Phase::Restoring)?;
                store.save(j)?;
                drop(install_lock);
                if j.initial_running {
                    authorize_start(store, j)?;
                    supervisor::start(i)?;
                    wait_ready(i, j, Some(&i.current_commit))?;
                }
                j.start_permit_expires = None;
                j.transition(Phase::Cancelled)?;
                store.save(j)?;
            }
            return Err(error);
        }
    }
    j.transition(Phase::Installing)?;
    store.save(j)?;
    if let Some(plan) = package_plan {
        let exit = package::install(&plan)?;
        let after = package::inventory(i, &plan.packages)?;
        j.package_inventory_after = Some(after.clone());
        store.save(j)?;
        finalize_package_install_with(
            i,
            &plan,
            exit,
            &after,
            supervisor::reload_after_package_install,
        )?;
    } else {
        let extracted = i
            .paths
            .state
            .join("transactions")
            .join(&j.transaction_id)
            .join("extracted");
        let artifact = update::select_cohort(&candidate, i)?[0];
        let package_root =
            native::archive_package_root(&extracted, artifact, &candidate.manifest().version)?;
        native::promote(i, store, j, &package_root)?;
    }
    j.transition(Phase::CandidateInstalled)?;
    store.save(j)?;
    let mut installed = i.clone();
    installed.current_version = candidate.manifest().version.clone();
    installed.current_tag = candidate.manifest().tag.clone();
    installed.current_commit = candidate.manifest().source_commit.clone();
    if installed.method == InstallMethod::MacosNative {
        installed.architecture = Architecture::Arm64;
    }
    installed.trust_key_ids = native::installed_trust_keys(&installed, candidate.key_id())?;
    installed.last_transaction_id = Some(j.transaction_id.clone());
    save_installation(&installed)?;
    transaction::revalidate_policy(&installed, j)?;
    j.transition(Phase::Restoring)?;
    store.save(j)?;
    drop(install_lock);
    if j.initial_running {
        authorize_start(store, j)?;
        supervisor::request_start(&installed)?;
        wait_ready(&installed, j, Some(&candidate.manifest().source_commit))?;
    } else if !supervisor::observe(&installed)?.stopped() {
        return Err(Error::new(
            ErrorCode::PolicyConflict,
            "initially stopped installation was started externally; restoration held",
        ));
    }
    j.start_permit_expires = None;
    j.transition(Phase::Committed)?;
    store.save(j)?;
    native::retire_after_commit(&installed, store, j);
    Ok(())
}
/// The worker owns systemd reload after its exact signed package cohort commits.
/// Keep the executor injectable for file-only regression fixtures; production
/// always supplies the fixed bounded native reload operation above.
pub fn finalize_package_install_with(
    i: &InstallationV1,
    plan: &package::PackagePlan,
    exit: i32,
    after: &str,
    reload: impl FnOnce(&InstallationV1) -> Result<()>,
) -> Result<()> {
    if exit != 0 {
        return Err(Error::new(ErrorCode::RecoveryRequired, format!("package manager exited {exit}; preserve stopped daemon and inspect exact package inventory; never automatically restore DB/Raft")));
    }
    package::validate_installed(i, plan, after)?;
    reload(i)
}

pub fn save_installation(i: &InstallationV1) -> Result<()> {
    i.validate()?;
    let path = default_record()?;
    secure_fs::open_dir(
        path.parent()
            .ok_or_else(|| Error::new(ErrorCode::InvalidInstallation, "record parent"))?,
        i.owner_uid,
    )?
    .write(
        "installation.json",
        &serde_json::to_vec(i)?,
        if i.method == InstallMethod::MacosNative {
            0o600
        } else {
            0o644
        },
    )
}
/// Bounded boot reconciliation never invokes supervisors or package managers (a
/// service ordered before plurxd must not synchronously start that same unit).
/// An untouched preparation can be cancelled without GUI availability; later
/// phases retain their durable evidence and use the read-only start guard.
pub fn boot_reconcile(i: &InstallationV1) -> Result<()> {
    require_owner(i)?;
    let root = i.state_dir()?;
    let transactions = root.child("transactions", false)?;
    if transaction::read_active(&root, &transactions)?.is_some_and(|j| j.phase == Phase::Prepared) {
        let store = TransactionStore::locked(i)?;
        if let Some(mut j) = store.active()? {
            if j.installation_id != i.installation_id {
                return Err(Error::new(
                    ErrorCode::RecoveryRequired,
                    "boot journal belongs to another installation",
                ));
            }
            if j.phase == Phase::Prepared {
                j.transition(Phase::Cancelled)?;
                j.start_permit_expires = None;
                j.detail = Some("Boot reconciliation cancelled unchanged prepared transaction; no daemon or package mutation".into());
                store.save(&j)?;
            }
        }
    }
    transaction::guard(i)
}
/// Explicit recovery never fetches or starts a new release. Unknown/partial package state
/// stays stopped with a repair instruction; no nested apt/dnf from a boot/prestart hook.
pub fn recover(i: &InstallationV1, id: &str) -> Result<()> {
    require_owner(i)?;
    let store = TransactionStore::locked(i)?;
    let mut j = store.recovery_target(i, id)?;
    if j.phase == Phase::ShutdownCommitted {
        transaction::verify_unchanged(i, &store, &j)?;
        transaction::revalidate_policy(i, &j)?;
        let receipt = transaction::shutdown_receipt(i, &j)?;
        let expected = j.process.as_ref().ok_or_else(|| {
            Error::new(
                ErrorCode::UnsafeShutdown,
                "committed shutdown has no bound process identity",
            )
        })?;
        if expected.uid != i.service_uid {
            return Err(Error::new(
                ErrorCode::UnsafeShutdown,
                "committed process does not belong to the installed service UID",
            ));
        }
        let process_gone = !process::still_same(&process::KernelProcess {
            pid: expected.pid,
            uid: expected.uid,
            generation: expected.start_generation.clone(),
        })?;
        let observed = transaction::revalidate_policy(i, &j)?;
        j.complete_clean_shutdown(receipt, process_gone, observed.stopped())?;
        store.save(&j)?;
    }
    match j.phase {
        Phase::Committed | Phase::Cancelled => Ok(()),
        Phase::Prepared => { j.transition(Phase::Cancelled)?; store.save(&j) },
        Phase::CleanStop => {
            transaction::revalidate_policy(i, &j)?;
            if i.current_version != j.old_version { return Err(Error::new(ErrorCode::RecoveryRequired, "old binary identity changed; explicit repair required")); }
            j.transition(Phase::Restoring)?;
            restart_unchanged(i, &store, &mut j)
        }
        Phase::Restoring if transaction::restores_unchanged(i, &j) => {
            // No files are replaced under the recorded policy, so a config
            // edited to repair the failed start does not hold it; the start
            // itself still refuses a masked or externally managed service.
            transaction::verify_unchanged(i, &store, &j)?;
            restart_unchanged(i, &store, &mut j)
        }
        Phase::Restoring if i.method == InstallMethod::MacosNative && j.operation == Operation::Upgrade => {
            let result = restore_promoted_native(i, &store, &mut j);
            if let Err(error) = &result {
                record_failure(&store, &mut j, error)?;
            }
            result
        }
        Phase::Installing if i.method == InstallMethod::MacosNative && j.rollback == update::Rollback::BinaryCompatible => {
            let _install_lock = crate::launch_lock::acquire_for_installation(i)?;
            if !supervisor::observe(i)?.stopped() { return Err(Error::new(ErrorCode::RecoveryRequired, "cannot restore a runtime while a daemon or wrapper process exists")); }
            let old: InstallationV1 = store.dir(id)?.json("installation-before.json")?;
            old.validate()?;
            if old.installation_id != i.installation_id || old.current_version != j.old_version { return Err(Error::new(ErrorCode::RecoveryRequired, "retained installation identity differs")); }
            native::rollback(&old, &store, &j)?;
            save_installation(&old)?;
            j.detail = Some("Retained compatible native closure restored; no data restored. Explicit Start may follow inspection.".into());
            j.phase = Phase::Committed; store.save(&j)
        }
        _ => Err(Error::new(ErrorCode::RecoveryRequired, format!("transaction at {:?} requires explicit exact package/closure repair and identity verification; no forced stop or automatic DB/Raft restore", j.phase))),
    }
}

/// The operator stopped the service and turned its startup off after `j`
/// began. Finishing `j` must not start it again.
fn disabled_since(j: &JournalV1, now: &supervisor::Observation) -> bool {
    now.stopped()
        && j.initial_startup.state == StartupState::Enabled
        && now.startup.state == StartupState::Disabled
}
/// Finish a restoration that changed no files: start the daemon if it was
/// meant to run and is not already up, then commit once it is ready.
fn restart_unchanged(
    i: &InstallationV1,
    store: &TransactionStore,
    j: &mut JournalV1,
) -> Result<()> {
    let result = (|| {
        if transaction::wants_running(j) && !disabled_since(j, &supervisor::observe(i)?) {
            authorize_start(store, j)?;
            supervisor::request_start(i)?;
            wait_ready(i, j, None)?;
        }
        j.transition(transaction::unchanged_outcome(j))?;
        j.start_permit_expires = None;
        j.detail = None;
        store.save(j)
    })();
    if let Err(error) = &result {
        record_start_failure(i, store, j, error)?;
    }
    result
}

fn restore_promoted_native(
    i: &InstallationV1,
    store: &TransactionStore,
    j: &mut JournalV1,
) -> Result<()> {
    native::verify_promoted_installation(i, store, j)?;
    let observed = transaction::revalidate_policy(i, j)?;
    let restore_running = native::restore_running(store, j)?;
    if restore_running.unwrap_or(j.initial_running) {
        let mut start_requested = false;
        if observed.stopped() {
            if restore_running.is_none() {
                return Err(Error::new(
                    ErrorCode::RecoveryRequired,
                    "older native transaction has no recorded start request; inspect the restoration before retrying",
                ));
            }
            authorize_start(store, j)?;
            start_requested = supervisor::request_start(i)?;
        }
        let bound = match wait_bound_ready(i, j, Some(&i.current_commit)) {
            Err(_)
                if restore_running == Some(true)
                    && !start_requested
                    && transaction::revalidate_policy(i, j)?.stopped() =>
            {
                // The previous observation can be a wrapper that later exits.
                // Start only after rechecking policy and confirming it is gone.
                authorize_start(store, j)?;
                supervisor::request_start(i)?;
                wait_bound_ready(i, j, Some(&i.current_commit))?
            }
            result => result?,
        };
        transaction::revalidate_policy(i, j)?;
        bound.revalidate()?;
    } else if !observed.stopped() {
        return Err(Error::new(
            ErrorCode::RecoveryRequired,
            "candidate must remain stopped according to the recorded restoration policy",
        ));
    }
    j.transition(Phase::Committed)?;
    j.start_permit_expires = None;
    j.detail = None;
    store.save(j)?;
    native::retire_after_commit(i, store, j);
    Ok(())
}

#[cfg(test)]
mod readiness_tests {
    use super::*;

    #[test]
    fn recovery_leaves_a_service_disabled_after_the_restart_stopped() {
        let mut j: JournalV1 = serde_json::from_value(serde_json::json!({
            "schema_version": 1, "transaction_id": uuid::Uuid::new_v4().to_string(),
            "installation_id": uuid::Uuid::new_v4().to_string(),
            "operation": "restart", "old_version": "0.7.0", "target_version": null,
            "phase": "restoring", "initial_running": true,
            "initial_startup": {"state": "enabled", "detail": null},
            "policy_revision": "fixture", "config_digest": "fixture",
            "rollback": "binary_compatible"
        }))
        .expect("journal fixture");
        let now = |startup| supervisor::Observation {
            state: ServiceState::Stopped,
            startup: StartupStateV1::new(startup),
            process: None,
            supervisor: SupervisorIdentityV1 {
                kind: SupervisorKind::Systemd,
                name: "fixture".into(),
                invocation_id: String::new(),
            },
            policy_revision: "fixture".into(),
        };
        let mut up = now(StartupState::Enabled);
        assert!(
            !restart_is_over(&j, &up),
            "with no daemon the journal still says one should run"
        );
        up.process = Some(process::KernelProcess {
            pid: 1,
            uid: 501,
            generation: String::new(),
        });
        assert!(restart_is_over(&j, &up), "a slow daemon needs no recovery");
        j.operation = Operation::Upgrade;
        assert!(
            !restart_is_over(&j, &up),
            "an upgrade still has files to prove"
        );
        j.operation = Operation::Restart;
        assert!(disabled_since(&j, &now(StartupState::Disabled)));
        assert!(!disabled_since(&j, &now(StartupState::Enabled)));
        j.initial_startup = StartupStateV1::new(StartupState::Disabled);
        assert!(
            !disabled_since(&j, &now(StartupState::Disabled)),
            "a server started by hand was already disabled"
        );
    }

    #[test]
    fn matched_candidate_waits_for_readiness_and_mismatches_are_diagnosed() {
        let mut identity = DaemonIdentityV1 {
            schema_version: 1,
            installation_id: String::new(),
            process: ProcessIdentityV1 {
                pid: 1,
                uid: 501,
                start_generation: String::new(),
                nonce: String::new(),
            },
            node_id: "node".into(),
            instance_id: String::new(),
            version: "0.9.3".into(),
            build: "commit".into(),
            browser_origin: String::new(),
            supervisor: SupervisorIdentityV1 {
                kind: SupervisorKind::Launchd,
                name: String::new(),
                invocation_id: String::new(),
            },
            ready: false,
        };
        let state = |identity: &DaemonIdentityV1| {
            readiness("0.9.3", Some("commit"), Some("node"), identity)
        };
        assert!(
            matches!(state(&identity), Readiness::Starting(detail) if detail.contains("/readyz"))
        );
        identity.ready = true;
        assert_eq!(state(&identity), Readiness::Ready);
        identity.node_id = "other".into();
        assert!(
            matches!(state(&identity), Readiness::Wrong(detail) if detail.contains("different node"))
        );
        identity.build = "other".into();
        assert!(
            matches!(state(&identity), Readiness::Wrong(detail) if detail.contains("different build"))
        );
        identity.version = "0.9.4".into();
        assert!(
            matches!(state(&identity), Readiness::Wrong(detail) if detail.contains("different version"))
        );
        // A daemon that is not this start's is never waited for as "starting".
        identity.ready = false;
        assert!(matches!(state(&identity), Readiness::Wrong(_)));
    }

    fn daemon(pid: u32) -> process::KernelProcess {
        process::KernelProcess {
            pid,
            uid: 501,
            generation: format!("generation-{pid}"),
        }
    }
    const EARLY: Duration = Duration::from_secs(59);
    const LATE: Duration = Duration::from_secs(127);

    #[test]
    fn a_start_slower_than_the_ordinary_wait_is_followed_while_its_process_lives() {
        // The 2026-12-24 install: socket open 127 s after the start request.
        let mut wait = StartWait::default();
        assert_eq!(
            wait.after(EARLY, StartView::Alive(daemon(7))),
            StartVerdict::Wait
        );
        assert_eq!(
            wait.after(READY_WAIT, StartView::Alive(daemon(7))),
            StartVerdict::Wait
        );
        assert_eq!(
            wait.after(LATE, StartView::Alive(daemon(7))),
            StartVerdict::Wait
        );
        assert_eq!(wait.after(LATE, StartView::Unknown), StartVerdict::Wait);
        assert_eq!(
            wait.after(
                STARTING_WAIT - Duration::from_secs(1),
                StartView::Alive(daemon(7))
            ),
            StartVerdict::Wait
        );
        assert!(matches!(
            wait.after(STARTING_WAIT, StartView::Alive(daemon(7))),
            StartVerdict::GiveUp(Some(reason)) if reason.contains("still starting after 600 s")
        ));
    }

    #[test]
    fn a_start_with_no_process_fails_at_the_ordinary_wait() {
        for last in [StartView::Gone, StartView::Wrong] {
            let mut wait = StartWait::default();
            // Launch races and a supervisor's own second attempt stay inside it.
            assert_eq!(wait.after(EARLY, StartView::Gone), StartVerdict::Wait);
            assert_eq!(
                wait.after(EARLY, StartView::Alive(daemon(7))),
                StartVerdict::Wait
            );
            assert_eq!(
                wait.after(EARLY, StartView::Alive(daemon(8))),
                StartVerdict::Wait
            );
            assert_eq!(
                wait.after(READY_WAIT, last.clone()),
                StartVerdict::GiveUp(None)
            );
            // Nothing was alive at the last answer, so silence proves nothing.
            let mut wait = StartWait::default();
            assert_eq!(wait.after(EARLY, last), StartVerdict::Wait);
            assert_eq!(
                wait.after(READY_WAIT, StartView::Unknown),
                StartVerdict::GiveUp(None)
            );
        }
    }

    #[test]
    fn an_unanswered_supervisor_query_as_the_ordinary_wait_ends_does_not_fail_a_live_start() {
        let mut wait = StartWait::default();
        assert_eq!(
            wait.after(EARLY, StartView::Alive(daemon(7))),
            StartVerdict::Wait
        );
        assert_eq!(wait.after(EARLY, StartView::Unknown), StartVerdict::Wait);
        assert_eq!(
            wait.after(READY_WAIT, StartView::Unknown),
            StartVerdict::Wait
        );
        assert_eq!(
            wait.after(LATE, StartView::Alive(daemon(7))),
            StartVerdict::Wait
        );
        assert_eq!(wait.followed, Some(daemon(7)));
    }

    #[test]
    fn a_followed_process_that_is_not_this_starts_daemon_ends_the_wait_as_wrong_not_as_ended() {
        let mut wait = StartWait::default();
        assert_eq!(
            wait.after(READY_WAIT, StartView::Alive(daemon(7))),
            StartVerdict::Wait
        );
        assert_eq!(
            wait.after(LATE, StartView::Wrong),
            StartVerdict::GiveUp(None)
        );
        let alive = StartView::Alive(daemon(7));
        let mismatch = Error::new(ErrorCode::IdentityMismatch, "peer");
        let closed = Error::new(ErrorCode::Unavailable, "not listening");
        assert_eq!(
            view_after_refusal(alive.clone(), &mismatch),
            StartView::Wrong
        );
        assert_eq!(view_after_refusal(alive.clone(), &closed), alive);
        // With no process there is nothing to call wrong.
        assert_eq!(
            view_after_refusal(StartView::Gone, &mismatch),
            StartView::Gone
        );
    }

    #[test]
    fn a_followed_start_fails_as_soon_as_its_process_ends_or_is_replaced() {
        for view in [StartView::Gone, StartView::Alive(daemon(8))] {
            let mut wait = StartWait::default();
            assert_eq!(
                wait.after(READY_WAIT, StartView::Alive(daemon(7))),
                StartVerdict::Wait
            );
            assert!(matches!(
                wait.after(LATE, view),
                StartVerdict::GiveUp(Some(reason)) if reason.contains("process 7 ended")
            ));
        }
    }
}

#[cfg(test)]
mod startup_path_tests {
    use super::*;
    use std::os::unix::{ffi::OsStringExt, fs::PermissionsExt};

    #[test]
    fn xdg_writer_and_reader_resolve_the_same_absolute_config_home() {
        let xdg = OsStr::new("/custom/config");
        let home = OsStr::new("/user/home");
        for writing in [false, true] {
            assert_eq!(
                tray_config_home(Some(xdg), Some(home), writing).expect("XDG"),
                Some(PathBuf::from("/custom/config"))
            );
            assert_eq!(
                tray_config_home(None, Some(home), writing).expect("HOME"),
                Some(PathBuf::from("/user/home/.config"))
            );
            assert_eq!(
                tray_config_home(Some(xdg), Some(OsStr::new("relative")), writing)
                    .expect("XDG wins"),
                Some(PathBuf::from("/custom/config"))
            );
        }
    }
    #[test]
    fn xdg_writer_refuses_invalid_set_paths_while_reader_ignores_them() {
        let home = OsStr::new("/user/home");
        for invalid in [
            std::ffi::OsString::from(""),
            "relative/config".into(),
            "/bad\0path".into(),
            std::ffi::OsString::from_vec(b"/bad\xff".to_vec()),
        ] {
            assert_eq!(
                tray_config_home(Some(&invalid), Some(home), true)
                    .expect_err("must refuse writing")
                    .code,
                ErrorCode::PolicyConflict
            );
            assert_eq!(
                tray_config_home(Some(&invalid), Some(home), false)
                    .expect("read ignores invalid XDG"),
                Some(PathBuf::from("/user/home/.config"))
            );
            assert_eq!(
                tray_config_home(None, Some(&invalid), true)
                    .expect_err("invalid HOME")
                    .code,
                ErrorCode::PolicyConflict
            );
            assert_eq!(
                tray_config_home(None, Some(&invalid), false).expect("no user override"),
                None
            );
        }
    }
    #[test]
    fn xdg_tray_override_write_and_checkmark_readback_share_the_selected_file() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/desktop-startup-tests")
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&root).expect("scratch");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))
            .expect("private scratch");
        let root = root.canonicalize().expect("absolute scratch");
        let xdg = root.join("custom-config");
        let home = root.join("home");
        let system = root.join("system");
        std::fs::create_dir(&system).expect("system fixture");
        let system_file = system.join(TRAY_ENTRY);
        std::fs::write(&system_file, "[Desktop Entry]\nHidden=false\n").expect("system entry");
        let config = tray_config_home(Some(xdg.as_os_str()), Some(home.as_os_str()), true)
            .expect("write selection")
            .expect("user config");
        let read_config = tray_config_home(Some(xdg.as_os_str()), Some(home.as_os_str()), false)
            .expect("read selection")
            .expect("user config");
        let local = read_config.join("autostart").join(TRAY_ENTRY);
        assert_eq!(
            read_tray_startup(Some(&local), &system_file)
                .expect("system default")
                .state,
            StartupState::Enabled
        );
        for enabled in [false, true] {
            write_tray_startup(&config, enabled).expect("write user override");
            assert_eq!(
                read_tray_startup(Some(&local), &system_file)
                    .expect("read user override")
                    .state,
                if enabled {
                    StartupState::Enabled
                } else {
                    StartupState::Disabled
                }
            );
        }
        assert!(!home.join(".config/autostart").join(TRAY_ENTRY).exists());
        std::fs::remove_dir_all(root).expect("remove fixture");
    }
}
