//! The admitted FFprobe version command's original cgroup and launch owners.

use super::{
    read_bounded, register_probe_command_slot, spawned_probe_identity, BoundProbePipe,
    CapturedProbeOwner, DecodeFactError, ExecutableSnapshot, FixedProbeRootClosed,
    FixedProbeRootOutput, LinuxProbeReceiver, NativeFixedProbe, ProbeAdmittedCustody,
    ProbeEntryCutoff, ProbeExecutionSupervisor, ProbeExitAnchor, ProbeLaunchMode,
    ProbeOriginalOwners, ProbeSessionClosed, MAX_VERSION_BYTES,
    NATIVE_VERSION_SUPERVISOR_STACK_BYTES,
};
use crate::adaptive_resources::runtime::finite_native::NativeFactoryRef;
use crate::process::contained_launch::{
    install_native_stdout, ExecReport, LaunchFailure, OwnedContainedChild,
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

#[derive(Default)]
pub(super) struct VersionOwners {
    original_domain: Option<OwnedNativeDomain>,
    failed_domain: Option<NativeDomainCreateFailure>,
    failed_launch: Option<LaunchFailure>,
    child: Option<OwnedContainedChild>,
    supervisor: Option<ProbeExecutionSupervisor>,
    stdout: Option<BoundProbePipe<tokio::process::ChildStdout>>,
    anchor: Option<ProbeExitAnchor>,
    uncertain_close: bool,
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
            check_entry(cutoff, deadline)?;
            selected
                .factory
                .verify_finite_limits()
                .map_err(spawn_error)?;
            check_entry(cutoff, deadline)?;
            match selected
                .factory
                .root()
                .map_err(spawn_error)?
                .create_domain(selected.limits)
            {
                Ok(domain) => owners.original_domain = Some(domain),
                Err(failure) => {
                    let error = spawn_error(&failure);
                    owners.failed_domain = Some(failure);
                    return Err(error);
                }
            }
            let (probe, supervisor) =
                NativeFixedProbe::version(executable, path, ProbeLaunchMode::Production, deadline)?;
            owners.supervisor = Some(supervisor);
            check_entry(cutoff, deadline)?;
            let domain = owners
                .original_domain
                .take()
                .expect("original version leaf");
            let identity = domain.identity();
            let supervisor = owners
                .supervisor
                .take()
                .expect("original version supervisor");
            let (child, supervisor) = probe.launch_original(domain, supervisor);
            owners.supervisor = Some(supervisor);
            match child {
                Ok(child) => {
                    owners.child = Some(child);
                    Ok(identity)
                }
                Err(failure) => {
                    let error = spawn_error(format!("{:?}", failure.reason));
                    owners.failed_launch = Some(failure);
                    Err(error)
                }
            }
        })();
        (owners, result)
    }

    pub(super) async fn retry_cleanup(&mut self, deadline: Instant) -> io::Result<()> {
        if let Some(child) = self.child.as_mut() {
            child.request_kill()?;
        }
        if let Some(stdout) = self.stdout.take() {
            if let Err(error) = stdout.checked_close() {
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
                if child.reap_refused_native()? {
                    self.child = None;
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
                    Ok(()) => self.supervisor = None,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => return Err(error),
                }
            }
            if self.uncertain_close {
                return Err(io::Error::other(
                    "original native version descriptor close uncertain",
                ));
            }
            if !self.occupied() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "original native version cleanup",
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
    let pending = tokio::task::spawn_blocking(move || {
        VersionOwners::enter(selected, &executable, &path, &cutoff, deadline)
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
        assert!(slot.lock().unwrap().pending_version_launch.is_some());
        release.send(()).expect("original worker still present");
        finish_abandoned(&slot, Instant::now() + Duration::from_secs(2))
            .await
            .expect("join the original worker without reopening");
        assert!(!slot.lock().unwrap().has_original_owner());
    }
}
