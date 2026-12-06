//! Original cgroup and launch owners for the admitted fixed FFprobe commands.

use super::{
    enlist_probe_source, probe_source_deadline, read_bounded, register_probe_command_slot,
    run_probe_process, spawned_probe_identity, wait_for_cancellation, BoundProbePipe,
    CapturedProbeOwner, DecodeFactError, ExecutableSnapshot, FixedProbeRootClosed,
    FixedProbeRootOutput, LinuxProbeReceiver, NativeFixedProbe, ProbeAdmittedCustody,
    ProbeEntryCutoff, ProbeExecutionSupervisor, ProbeExitAnchor, ProbeLaunchMode,
    ProbeOriginalOwners, ProbeProjection, ProbeSessionClosed, ProbeSourceOffset,
    MAX_PROBE_STDERR_BYTES, MAX_VERSION_BYTES, NATIVE_VERSION_SUPERVISOR_STACK_BYTES,
};
use crate::adaptive_resources::runtime::finite_native::NativeFactoryRef;
use crate::process::contained_launch::{
    install_native_stderr, install_native_stdout, ExecReport, LaunchFailure, OwnedContainedChild,
};
use crate::process::containment::{
    NativeDomainCreateFailure, NativeDomainIdentity, NativeDomainLimits, OwnedNativeDomain,
};
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub(crate) struct VersionNativeLaunch {
    pub(crate) factory: NativeFactoryRef,
    pub(crate) limits: NativeDomainLimits,
    pub(crate) document_limits: Option<NativeDomainLimits>,
}

pub(crate) fn version_containment_projection(limits: NativeDomainLimits) -> Option<(u64, u64)> {
    let (launch_bytes, launch_handles) =
        crate::process::contained_launch::fixed_version_domain_projection();
    let requested_bytes = std::mem::size_of::<NativeFixedProbe>()
        .checked_add(NATIVE_VERSION_SUPERVISOR_STACK_BYTES)?
        .checked_add(std::mem::size_of::<LinuxProbeReceiver>())?
        .checked_add(2 * 4096 * std::mem::size_of::<libc::sock_filter>())?
        .checked_add(2 * libc::PATH_MAX as usize)?
        .checked_add(std::mem::size_of::<(
            VersionOwners,
            Result<NativeDomainIdentity, DecodeFactError>,
        )>())?;
    // A null file and sealed-image alias, four socket-pair setup handles,
    // three listener/transfer copies, and the one sandbox ruleset handle.
    let handles = launch_handles.checked_add(1 + 1 + 4 + 3 + 1)?;
    let bytes = launch_bytes
        .checked_add(requested_bytes as u64)?
        .checked_add(limits.memory_bytes())?;
    Some((bytes, handles))
}

pub(crate) fn document_containment_projection(limits: NativeDomainLimits) -> Option<(u64, u64)> {
    let (bytes, handles) = version_containment_projection(limits)?;
    // The document maps the original source, opens the stderr pipe, and
    // retains an offset and pause guard through native closure.
    let storage = std::mem::size_of::<(
        super::ProbeSourceOffset,
        crate::process::bounded::ChildPauseGuard,
    )>();
    Some((
        bytes.checked_add(storage as u64)?,
        handles.checked_add(1 + 2 + 1)?,
    ))
}

#[derive(Default)]
pub(super) struct VersionOwners {
    original_domain: Option<OwnedNativeDomain>,
    failed_domain: Option<NativeDomainCreateFailure>,
    failed_launch: Option<LaunchFailure>,
    child: Option<OwnedContainedChild>,
    supervisor: Option<ProbeExecutionSupervisor>,
    stdout: Option<BoundProbePipe<tokio::process::ChildStdout>>,
    stderr: Option<BoundProbePipe<tokio::process::ChildStderr>>,
    anchor: Option<ProbeExitAnchor>,
    document: bool,
    reaped_status: Option<std::process::ExitStatus>,
    uncertain_close: bool,
    // Declared last so the child is closed or handed to the reaper first.
    keeper: Option<LaunchKeeper>,
}

/// The thread that forked a native root, parked until that root is gone.
///
/// The root installs PDEATHSIG, which Linux binds to the forking thread, not
/// the process. A Tokio blocking worker retires after it idles, which would
/// SIGKILL a probe still running; the shared Command spawner would serialize
/// every launch behind a root's whole entry. One parked thread per live root
/// (at most MAX_ROOTS) keeps the root's parent alive without either.
pub(super) struct LaunchKeeper {
    _release: std::sync::mpsc::Sender<()>,
}

const LAUNCH_KEEPER_STACK_BYTES: usize = 1024 * 1024;

/// Runs one native entry on a fresh keeper thread inside the caller's
/// runtime, and keeps that thread parked while the entry left a child.
fn enter_on_keeper(
    work: impl FnOnce() -> (VersionOwners, Result<NativeDomainIdentity, DecodeFactError>)
        + Send
        + 'static,
) -> (VersionOwners, Result<NativeDomainIdentity, DecodeFactError>) {
    let runtime = tokio::runtime::Handle::try_current().ok();
    let (result_sender, result) = std::sync::mpsc::sync_channel(1);
    let (release, released) = std::sync::mpsc::channel::<()>();
    let spawned = std::thread::Builder::new()
        .name("plurx-native-root".into())
        .stack_size(LAUNCH_KEEPER_STACK_BYTES)
        .spawn(move || {
            let entered = {
                let _runtime = runtime.as_ref().map(tokio::runtime::Handle::enter);
                work()
            };
            let keep = entered.0.child.is_some();
            if result_sender.send(entered).is_ok() && keep {
                // Returns once the owner drops its keeper.
                let _ = released.recv();
            }
        });
    if let Err(error) = spawned {
        return (VersionOwners::default(), Err(spawn_error(error)));
    }
    match result.recv() {
        Ok((mut owners, entered)) => {
            if owners.child.is_some() {
                owners.keeper = Some(LaunchKeeper { _release: release });
            }
            (owners, entered)
        }
        Err(_) => (
            VersionOwners::default(),
            Err(spawn_error(
                "native root keeper stopped before entry returned",
            )),
        ),
    }
}

pub(super) type PendingLaunch =
    tokio::task::JoinHandle<(VersionOwners, Result<NativeDomainIdentity, DecodeFactError>)>;

impl VersionOwners {
    pub(super) fn occupied(&self) -> bool {
        self.original_domain.is_some()
            || self.failed_domain.is_some()
            || self.failed_launch.is_some()
            || self.child.is_some()
            || self.supervisor.is_some()
            || self.stdout.is_some()
            || self.stderr.is_some()
            || self.anchor.is_some()
            || self.uncertain_close
    }

    fn enter(
        selected: VersionNativeLaunch,
        executable: &ExecutableSnapshot,
        path: &std::path::Path,
        cutoff: &ProbeEntryCutoff,
        deadline: Instant,
    ) -> (Self, Result<NativeDomainIdentity, DecodeFactError>) {
        let mut owners = Self::default();
        let result = (|| {
            owners.open_domain(&selected.factory, selected.limits, cutoff, deadline)?;
            let (probe, supervisor) =
                NativeFixedProbe::version(executable, path, ProbeLaunchMode::Production, deadline)?;
            owners.supervisor = Some(supervisor);
            owners.launch_prepared(probe, cutoff, deadline)
        })();
        (owners, result)
    }

    fn open_domain(
        &mut self,
        factory: &NativeFactoryRef,
        limits: NativeDomainLimits,
        cutoff: &ProbeEntryCutoff,
        deadline: Instant,
    ) -> Result<(), DecodeFactError> {
        check_entry(cutoff, deadline)?;
        factory.verify_finite_limits().map_err(spawn_error)?;
        check_entry(cutoff, deadline)?;
        match factory.root().map_err(spawn_error)?.create_domain(limits) {
            Ok(domain) => {
                self.original_domain = Some(domain);
                Ok(())
            }
            Err(failure) => {
                let error = spawn_error(&failure);
                self.failed_domain = Some(failure);
                Err(error)
            }
        }
    }

    fn launch_prepared(
        &mut self,
        probe: NativeFixedProbe,
        cutoff: &ProbeEntryCutoff,
        deadline: Instant,
    ) -> Result<NativeDomainIdentity, DecodeFactError> {
        check_entry(cutoff, deadline)?;
        let domain = self
            .original_domain
            .take()
            .expect("original native probe leaf");
        let identity = domain.identity();
        let supervisor = self
            .supervisor
            .take()
            .expect("original native probe supervisor");
        let (child, supervisor) = probe.launch_original(domain, supervisor);
        self.supervisor = Some(supervisor);
        match child {
            Ok(child) => {
                self.child = Some(child);
                Ok(identity)
            }
            Err(failure) => {
                let error = spawn_error(format!("{:?}", failure.reason));
                self.failed_launch = Some(failure);
                Err(error)
            }
        }
    }

    fn enter_document(
        factory: NativeFactoryRef,
        limits: NativeDomainLimits,
        probe: NativeFixedProbe,
        supervisor: ProbeExecutionSupervisor,
        cutoff: &ProbeEntryCutoff,
        deadline: Instant,
    ) -> (Self, Result<NativeDomainIdentity, DecodeFactError>) {
        let mut owners = Self {
            supervisor: Some(supervisor),
            document: true,
            ..Self::default()
        };
        let result = owners
            .open_domain(&factory, limits, cutoff, deadline)
            .and_then(|()| owners.launch_prepared(probe, cutoff, deadline));
        (owners, result)
    }

    pub(super) async fn retry_cleanup(
        &mut self,
        deadline: Instant,
    ) -> io::Result<Option<(ProbeExecutionSupervisor, Option<std::process::ExitStatus>)>> {
        if let Some(child) = self.child.as_mut() {
            child.request_kill()?;
        }
        if let Some(stdout) = self.stdout.take() {
            if let Err(error) = stdout.checked_close() {
                self.uncertain_close = true;
                return Err(error);
            }
        }
        if let Some(stderr) = self.stderr.take() {
            if let Err(error) = stderr.checked_close() {
                self.uncertain_close = true;
                return Err(error);
            }
        }
        if let Some(anchor) = self.anchor.take() {
            if let Err(error) = anchor.checked_close() {
                self.uncertain_close = true;
                return Err(error);
            }
        }
        loop {
            if let Some(child) = self.child.as_mut() {
                if let Some(status) = child.try_wait()? {
                    self.reaped_status = Some(std::process::ExitStatus::from_raw(status));
                    if child.reap_refused_native()? {
                        self.child = None;
                        self.keeper = None;
                    }
                }
            }
            if let Some(domain) = self.original_domain.as_mut() {
                domain.request_termination()?;
                if domain.try_close_original()? {
                    self.original_domain = None;
                }
            }
            if let Some(failure) = self.failed_domain.as_mut() {
                if failure.retry_cleanup()? {
                    self.failed_domain = None;
                }
            }
            if let Some(failure) = self.failed_launch.as_mut() {
                if failure.try_cleanup()? {
                    self.failed_launch = None;
                }
            }
            if let Some(supervisor) = self.supervisor.as_mut() {
                match supervisor.try_finish_nonblocking() {
                    Ok(()) if !self.document => self.supervisor = None,
                    Ok(()) => {
                        if !self.uncertain_close
                            && self.child.is_none()
                            && self.original_domain.is_none()
                            && self.failed_domain.is_none()
                            && self.failed_launch.is_none()
                        {
                            let original =
                                self.supervisor.take().expect("original source supervisor");
                            return Ok(Some((original, self.reaped_status)));
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => return Err(error),
                }
            }
            if self.uncertain_close {
                return Err(io::Error::other(
                    "original native probe descriptor close uncertain",
                ));
            }
            if !self.occupied() {
                return Ok(None);
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "original native probe cleanup",
                ));
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

fn spawn_error(error: impl std::fmt::Display) -> DecodeFactError {
    DecodeFactError::Spawn(error.to_string())
}

fn read_error(error: impl std::fmt::Display) -> DecodeFactError {
    DecodeFactError::Read(error.to_string())
}

fn check_entry(cutoff: &ProbeEntryCutoff, deadline: Instant) -> Result<(), DecodeFactError> {
    cutoff.budget(deadline.saturating_duration_since(Instant::now()))?;
    Ok(())
}

fn retain_pending(owners: &mut ProbeOriginalOwners, pending: PendingLaunch) {
    owners.pending_version_launch = Some(pending);
}

fn retain_owners(owners: &mut ProbeOriginalOwners, original: VersionOwners) {
    owners.native_version = original;
}

async fn join_pending(
    slot: &Arc<Mutex<ProbeOriginalOwners>>,
    pending: PendingLaunch,
    deadline: Instant,
) -> Result<(VersionOwners, Result<NativeDomainIdentity, DecodeFactError>), DecodeFactError> {
    let mut pending = CapturedProbeOwner::new(pending, Some(Arc::clone(slot)), retain_pending);
    let result = tokio::time::timeout_at(deadline.into(), &mut *pending)
        .await
        .map_err(|_| DecodeFactError::Deadline)?;
    pending.release();
    result.map_err(|error| {
        slot.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .spawn_uncertain = true;
        spawn_error(error)
    })
}

pub(super) async fn finish_abandoned(
    slot: &Arc<Mutex<ProbeOriginalOwners>>,
    deadline: Instant,
) -> io::Result<()> {
    let pending = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .pending_version_launch
        .take();
    if let Some(pending) = pending {
        let (original, _) = join_pending(slot, pending, deadline)
            .await
            .map_err(io::Error::other)?;
        retain_owners(
            &mut slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            original,
        );
    }
    Ok(())
}

pub(super) async fn collect(
    selected: VersionNativeLaunch,
    executable: Arc<ExecutableSnapshot>,
    path: PathBuf,
    deadline: Instant,
    record: Arc<Mutex<Option<FixedProbeRootClosed>>>,
    close_operation_id: uuid::Uuid,
    custody: Arc<Mutex<ProbeAdmittedCustody>>,
) -> Result<Vec<u8>, DecodeFactError> {
    let slot =
        register_probe_command_slot(Some(&custody))?.ok_or(DecodeFactError::CacheInvariant)?;
    let cutoff = slot
        .lock()
        .map_err(|_| DecodeFactError::CacheInvariant)?
        .cutoff
        .clone();
    // The contained root installs PDEATHSIG: fork it on a keeper thread.
    let pending = tokio::task::spawn_blocking(move || {
        enter_on_keeper(move || {
            VersionOwners::enter(selected, &executable, &path, &cutoff, deadline)
        })
    });
    let (original, domain) = join_pending(&slot, pending, deadline).await?;
    let mut original = CapturedProbeOwner::new(original, Some(Arc::clone(&slot)), retain_owners);
    let domain = domain?;
    let child = original
        .child
        .as_mut()
        .ok_or(DecodeFactError::CacheInvariant)?;
    let process = spawned_probe_identity(child.id()).ok_or(DecodeFactError::CacheInvariant)?;
    let pidfd = child.original_pidfd_copy().map_err(spawn_error)?;
    original.anchor = Some(
        ProbeExitAnchor::bind_original_pidfd(
            pidfd,
            ProbeLaunchMode::Production,
            close_operation_id,
            Some(&slot),
        )
        .map_err(spawn_error)?,
    );
    let pipe = original
        .child
        .as_mut()
        .expect("original version root")
        .take_stdout();
    let mut stdout = None;
    install_native_stdout(pipe, &mut stdout, &mut original.uncertain_close).map_err(read_error)?;
    original.stdout = Some(BoundProbePipe {
        reader: stdout.ok_or(DecodeFactError::MissingPipe)?,
        bound_root_close_operation_id: close_operation_id,
        output_limit: MAX_VERSION_BYTES,
    });

    let (output, truncated) = {
        let owners = &mut *original;
        let stdout = owners.stdout.as_mut().ok_or(DecodeFactError::MissingPipe)?;
        let anchor = owners
            .anchor
            .as_mut()
            .ok_or(DecodeFactError::CacheInvariant)?;
        let child = owners
            .child
            .as_mut()
            .ok_or(DecodeFactError::CacheInvariant)?;
        let (output, joined) = tokio::time::timeout_at(deadline.into(), async {
            tokio::join!(read_bounded(&mut stdout.reader, MAX_VERSION_BYTES), async {
                anchor.wait_until_exit().await?;
                child.request_kill()
            })
        })
        .await
        .map_err(|_| DecodeFactError::Deadline)?;
        joined.map_err(read_error)?;
        output?
    };

    let child = original
        .child
        .as_mut()
        .ok_or(DecodeFactError::CacheInvariant)?;
    let exit_status = std::process::ExitStatus::from_raw(
        child
            .try_wait()
            .map_err(read_error)?
            .ok_or(DecodeFactError::CacheInvariant)?,
    );
    if child.poll_exec_report().map_err(read_error)? != ExecReport::ClosedWithoutReportedError
        || !exit_status.success()
        || output.is_empty()
        || truncated
    {
        return Err(DecodeFactError::ProbeIdentity(
            "bounded native version probe failed".into(),
        ));
    }
    let stdout_closed = original
        .stdout
        .take()
        .expect("original version pipe")
        .checked_close()
        .inspect_err(|_| original.uncertain_close = true)
        .map_err(read_error)?;
    let pidfd_closed = original
        .anchor
        .take()
        .expect("original version anchor")
        .checked_close()
        .inspect_err(|_| original.uncertain_close = true)
        .map_err(read_error)?;
    loop {
        let closed = original
            .child
            .as_mut()
            .expect("original version root")
            .try_close_native()
            .map_err(read_error)?;
        if closed {
            break;
        }
        if Instant::now() >= deadline {
            return Err(DecodeFactError::Deadline);
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    original.child = None;
    original.keeper = None;
    original
        .supervisor
        .as_mut()
        .expect("original version supervisor")
        .finish_joined()?;
    original.supervisor = None;
    *record.lock().map_err(|_| DecodeFactError::CacheInvariant)? = Some(FixedProbeRootClosed {
        stdout_projection: FixedProbeRootOutput::Version,
        identity: process,
        inherited_source: false,
        close_operation_id,
        exit_status,
        session_closed: ProbeSessionClosed::OriginalNativeLeafRemoved(domain),
        drained_stdout_bytes: output.len(),
        drained_stderr_bytes: 0,
        stdout_closed,
        stderr_closed: None,
        pidfd_closed,
    });
    original.release();
    Ok(output)
}

#[expect(
    clippy::too_many_arguments,
    reason = "The selected limits, original source, cutoff and close operation reach the same registered native owner."
)]
pub(super) async fn collect_document(
    factory: NativeFactoryRef,
    limits: NativeDomainLimits,
    probe: &super::DecodeProbeIdentity,
    source: &std::fs::File,
    source_offset: ProbeSourceOffset,
    projection: ProbeProjection,
    work: crate::process::ChildWork,
    deadline: Instant,
    cancelled: Option<&tokio_util::sync::CancellationToken>,
    close_operation_id: uuid::Uuid,
) -> Result<(Vec<u8>, FixedProbeRootClosed), DecodeFactError> {
    let slot = register_probe_command_slot(probe.admitted_custody.as_ref())?
        .ok_or(DecodeFactError::CacheInvariant)?;
    let mut offset =
        CapturedProbeOwner::new(source_offset, Some(Arc::clone(&slot)), |owners, offset| {
            owners.source_offset = Some(offset)
        });
    let pause = enlist_probe_source(cancelled).await?;
    let mut pause = CapturedProbeOwner::new(pause, Some(Arc::clone(&slot)), |owners, pause| {
        owners.pause = pause
    });
    let cutoff = slot
        .lock()
        .map_err(|_| DecodeFactError::CacheInvariant)?
        .cutoff
        .clone();
    check_entry(&cutoff, deadline)?;
    // The original async task still has the source's authorization and
    // pause scope. Prepare here, and hand the exact launch owners to the
    // already registered blocking operation.
    let (prepared, supervisor) = NativeFixedProbe::source_projection(
        probe,
        source,
        projection,
        probe_source_deadline(deadline),
        work,
    )?;
    let output_limit = projection.output_limit();
    let stdout_projection = match projection {
        ProbeProjection::SourceDocument => FixedProbeRootOutput::SourceDocument,
        ProbeProjection::HevcConfiguration(_) => FixedProbeRootOutput::HevcConfiguration,
        _ => return Err(DecodeFactError::CacheInvariant),
    };
    // Forked on a keeper thread for the same PDEATHSIG reason.
    let pending = tokio::task::spawn_blocking(move || {
        enter_on_keeper(move || {
            VersionOwners::enter_document(factory, limits, prepared, supervisor, &cutoff, deadline)
        })
    });
    let (owners, domain) = join_pending(&slot, pending, deadline).await?;
    let mut owners = CapturedProbeOwner::new(owners, Some(Arc::clone(&slot)), retain_owners);
    let domain = domain?;
    let child = owners
        .child
        .as_mut()
        .ok_or(DecodeFactError::CacheInvariant)?;
    let identity = spawned_probe_identity(child.id()).ok_or(DecodeFactError::CacheInvariant)?;
    let group = libc::pid_t::try_from(identity.pid).map_err(spawn_error)?;
    let pidfd = child.original_pidfd_copy().map_err(spawn_error)?;
    owners.anchor = Some(
        ProbeExitAnchor::bind_original_pidfd(
            pidfd,
            probe.launch_mode,
            close_operation_id,
            Some(&slot),
        )
        .map_err(spawn_error)?,
    );
    let stdout = owners
        .child
        .as_mut()
        .expect("original source probe")
        .take_stdout();
    let mut reader = None;
    install_native_stdout(stdout, &mut reader, &mut owners.uncertain_close).map_err(read_error)?;
    owners.stdout = Some(BoundProbePipe {
        reader: reader.ok_or(DecodeFactError::MissingPipe)?,
        bound_root_close_operation_id: close_operation_id,
        output_limit,
    });
    let stderr = owners
        .child
        .as_mut()
        .expect("original source probe")
        .take_stderr();
    let mut reader = None;
    install_native_stderr(stderr, &mut reader, &mut owners.uncertain_close).map_err(read_error)?;
    owners.stderr = Some(BoundProbePipe {
        reader: reader.ok_or(DecodeFactError::MissingPipe)?,
        bound_root_close_operation_id: close_operation_id,
        output_limit: MAX_PROBE_STDERR_BYTES,
    });
    let remaining = probe_source_deadline(deadline).saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(DecodeFactError::Deadline);
    }
    let (stdout, stderr, exited) = {
        let original = &mut *owners;
        let stdout = original.stdout.as_mut().expect("retained source stdout");
        let stderr = original.stderr.as_mut().expect("retained source stderr");
        let anchor = original.anchor.as_mut().expect("retained source pidfd");
        let child = original.child.as_mut().expect("retained source probe");
        tokio::select! {
            biased;
            _ = wait_for_cancellation(cancelled) => return Err(DecodeFactError::Cancelled),
            outcome = run_probe_process(pause.as_ref(), Some(group), remaining, async {
                tokio::join!(
                    read_bounded(&mut stdout.reader, output_limit),
                    read_bounded(&mut stderr.reader, MAX_PROBE_STDERR_BYTES),
                    async {
                        anchor.wait_until_exit().await?;
                        child.request_kill()
                    },
                )
            }) => outcome.map_err(|_| DecodeFactError::Deadline)?,
        }
    };
    exited.map_err(read_error)?;
    let (stdout, stdout_truncated) = stdout?;
    let (stderr, stderr_truncated) = stderr?;
    let child = owners.child.as_mut().expect("original source probe");
    let exit_status = std::process::ExitStatus::from_raw(
        child
            .try_wait()
            .map_err(read_error)?
            .ok_or(DecodeFactError::CacheInvariant)?,
    );
    owners.reaped_status = Some(exit_status);
    if stdout_truncated || stderr_truncated {
        return Err(DecodeFactError::OversizedOutput);
    }
    if owners
        .child
        .as_mut()
        .expect("original source probe")
        .poll_exec_report()
        .map_err(read_error)?
        != ExecReport::ClosedWithoutReportedError
        || !exit_status.success()
    {
        let reason = String::from_utf8_lossy(&stderr)
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("FFprobe gave no reason")
            .chars()
            .take(512)
            .collect();
        return Err(DecodeFactError::Failed(exit_status.code(), reason));
    }
    let stdout_closed = owners
        .stdout
        .take()
        .expect("original source stdout")
        .checked_close()
        .inspect_err(|_| owners.uncertain_close = true)
        .map_err(read_error)?;
    let stderr_closed = owners
        .stderr
        .take()
        .expect("original source stderr")
        .checked_close()
        .inspect_err(|_| owners.uncertain_close = true)
        .map_err(read_error)?;
    let pidfd_closed = owners
        .anchor
        .take()
        .expect("original source pidfd")
        .checked_close()
        .inspect_err(|_| owners.uncertain_close = true)
        .map_err(read_error)?;
    while !owners
        .child
        .as_mut()
        .expect("original source probe")
        .try_close_native()
        .map_err(read_error)?
    {
        if Instant::now() >= probe_source_deadline(deadline) {
            return Err(DecodeFactError::Deadline);
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    owners.child = None;
    owners.keeper = None;
    let supervisor = owners
        .supervisor
        .as_mut()
        .expect("original source supervisor");
    supervisor.finish_joined()?;
    offset
        .restore()
        .map_err(|error| DecodeFactError::SourceMetadata(error.to_string()))?;
    supervisor.mark_original_source_joined();
    owners.supervisor = None;
    pause.release();
    offset.release();
    owners.release();

    let stdout_len = stdout.len();
    Ok((
        stdout,
        FixedProbeRootClosed {
            stdout_projection,
            identity,
            inherited_source: true,
            close_operation_id,
            exit_status,
            session_closed: ProbeSessionClosed::OriginalNativeLeafRemoved(domain),
            drained_stdout_bytes: stdout_len,
            drained_stderr_bytes: stderr.len(),
            stdout_closed,
            stderr_closed: Some(stderr_closed),
            pidfd_closed,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn timed_out_native_version_wait_keeps_original_launch_joinable() {
        let slot = Arc::new(Mutex::new(ProbeOriginalOwners::default()));
        let (entered, observing) = tokio::sync::oneshot::channel();
        let (release, waiting) = tokio::sync::oneshot::channel();
        let pending = tokio::task::spawn_blocking(move || {
            entered
                .send(())
                .expect("test still observes the original worker");
            waiting
                .blocking_recv()
                .expect("original version worker released");
            (VersionOwners::default(), Err(DecodeFactError::Cancelled))
        });
        observing.await.expect("original worker started");
        let result = join_pending(&slot, pending, Instant::now() + Duration::from_millis(30)).await;
        assert!(matches!(result, Err(DecodeFactError::Deadline)));
        assert!(slot
            .lock()
            .expect("probe owner lock")
            .pending_version_launch
            .is_some());
        release.send(()).expect("original worker still present");
        finish_abandoned(&slot, Instant::now() + Duration::from_secs(2))
            .await
            .expect("join the original worker without reopening");
        assert!(!slot.lock().expect("probe owner lock").has_original_owner());
    }
}
