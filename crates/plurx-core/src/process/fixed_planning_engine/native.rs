//! Retained native launch and closure for the original engine commands.
use super::*;
use crate::adaptive_resources::runtime::finite_native::NativeFactoryRef;
use crate::process::contained_launch::{
    install_native_stderr, install_native_stdout, ExecReport, FiniteNativeProfile,
    FixedEngineCommand, LaunchFailure, OwnedContainedChild,
};
use crate::process::containment::{
    NativeDomainCreateFailure, NativeDomainLimits, OwnedNativeDomain,
};
use std::os::unix::process::ExitStatusExt;
use tokio::process::{ChildStderr, ChildStdout};

#[cfg(target_arch = "x86_64")]
mod planner;
#[cfg(target_arch = "x86_64")]
pub(crate) use planner::{
    planner_worker_projection, RawPlannerMode, RawProbePlanner, SealedPlannerWorker,
    PLANNER_WORKER_LIMITS,
};

pub(crate) const ENGINE_LEAF_MEMORY: u64 = 128 * 1024 * 1024;
pub(crate) const ENGINE_LEAF_TASKS: u32 = 16;

#[cfg(target_arch = "x86_64")]
pub(crate) fn planning_projection() -> (u64, u64, u64) {
    let (domain_bytes, domain_handles) =
        crate::process::contained_launch::fixed_version_domain_projection();
    // Reuse the exact finite profile storage, plus its file vector, borrowed
    // read grants, fixed arguments, and the second output pipe and high FDs.
    let setup = std::mem::size_of::<FiniteNativeProfile>()
        + std::mem::size_of::<SealedEngineCustody>()
        + 250 * (std::mem::size_of::<std::fs::File>() + std::mem::size_of::<&std::fs::File>())
        + 16 * 1024;
    (
        2 * (ENGINE_LEAF_MEMORY + domain_bytes + setup as u64),
        2 * (domain_handles + 12),
        2 * u64::from(ENGINE_LEAF_TASKS - 1),
    )
}

pub(super) struct SealedEngineCustody {
    profile: FiniteNativeProfile,
    domain: Option<OwnedNativeDomain>,
    failed_domain: Option<NativeDomainCreateFailure>,
    failed_launch: Option<LaunchFailure>,
    child: Option<OwnedContainedChild>,
    stdout: Option<BoundPipeReader<ChildStdout>>,
    stderr: Option<BoundPipeReader<ChildStderr>>,
    close_uncertain: bool,
}

impl SealedEngineCustody {
    fn new() -> Self {
        Self {
            profile: FiniteNativeProfile::empty(),
            domain: None,
            failed_domain: None,
            failed_launch: None,
            child: None,
            stdout: None,
            stderr: None,
            close_uncertain: false,
        }
    }

    fn close_pipe<R: EngineOwnedPipe>(
        slot: &mut Option<BoundPipeReader<R>>,
        close_uncertain: &mut bool,
    ) -> io::Result<()> {
        if let Some(pipe) = slot.take() {
            let result = pipe
                .reader
                .into_engine_owned_fd()
                .and_then(|fd| checked_close_owned_fd(fd).map_err(|(error, _)| error));
            if result.is_err() {
                *close_uncertain = true;
            }
            result?;
        }
        Ok(())
    }

    fn close_drained_pipe<R: EngineOwnedPipe>(
        slot: &mut Option<BoundPipeReader<R>>,
        drained: usize,
        close_uncertain: &mut bool,
    ) -> io::Result<FixedEnginePipeClosed> {
        slot.take()
            .ok_or_else(|| io::Error::other("missing original engine pipe"))?
            .checked_close(drained)
            .map_err(|(error, _)| {
                *close_uncertain = true;
                error
            })
    }

    pub(super) async fn retry_cleanup(&mut self, deadline: Instant) -> io::Result<()> {
        if let Some(child) = self.child.as_mut() {
            child.request_kill()?;
        }
        Self::close_pipe(&mut self.stdout, &mut self.close_uncertain)?;
        Self::close_pipe(&mut self.stderr, &mut self.close_uncertain)?;
        loop {
            if let Some(child) = self.child.as_mut() {
                child.request_kill()?;
                if child.try_wait()?.is_some() && child.reap_refused_native()? {
                    // Refused reap can close the controls independently of
                    // an earlier uncertain setup or output close.
                    self.close_uncertain |= !matches!(child.try_close_native(), Ok(true));
                    self.child = None;
                }
            }
            if let Some(original) = self.domain.as_mut() {
                original.request_termination()?;
                if original.try_close_original()? {
                    self.domain = None;
                }
            }
            if let Some(failure) = self.failed_launch.as_mut() {
                if failure.try_cleanup()? {
                    self.failed_launch = None;
                }
            }
            if let Some(failure) = self.failed_domain.as_mut() {
                let checked = failure.close_checked_preclone_setup()?;
                if checked || failure.retry_cleanup()? {
                    self.close_uncertain |= !checked;
                    self.failed_domain = None;
                }
            }
            if self.child.is_none()
                && self.domain.is_none()
                && self.failed_launch.is_none()
                && self.failed_domain.is_none()
            {
                break;
            }
            check_original_engine_entry(deadline, None)?;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        self.profile.close_original_objects()?;
        if self.close_uncertain {
            return Err(io::Error::other(
                "original sealed engine pipe close is uncertain",
            ));
        }
        Ok(())
    }
}

pub(super) struct EngineRootOwners {
    pub close: Uuid,
    pub stdout: (Uuid, Uuid),
    pub stderr: (Uuid, Uuid),
}

#[expect(
    clippy::too_many_arguments,
    reason = "The exact prearmed root and package handles are passed without an extra retained allocation."
)]
pub(super) async fn run_sealed_engine_command(
    factory: &NativeFactoryRef,
    mode: FixedEngineCommand,
    producer: &BoundEngineFile,
    interpreter: &std::fs::File,
    libraries: &[&std::fs::File],
    owners: EngineRootOwners,
    deadline: Instant,
    continuous: Option<&crate::cluster::clock::ContinuousDeadline>,
    phase: FixedEngineFailurePhase,
) -> Result<ClosedCommand, FixedEngineNativeFailure> {
    // Allocate the measured original owner before it acquires a leaf or
    // launch handle. Refusal transfers that same owner.
    let mut original = Box::new(SealedEngineCustody::new());
    let result = async {
        let original = original.as_mut();
        check_original_engine_entry(deadline, continuous)?;
        original
            .profile
            .prepare_fixed_engine(mode, &producer.file, interpreter, libraries)?;
        check_original_engine_entry(deadline, continuous)?;
        factory.verify_finite_limits()?;
        let limits = NativeDomainLimits::new(ENGINE_LEAF_MEMORY, ENGINE_LEAF_TASKS)?;
        let root = factory.root()?;
        check_original_engine_entry(deadline, continuous)?;
        let domain = match root.create_domain(limits) {
            Ok(domain) => domain,
            Err(failure) => {
                let error = io::Error::other(failure.to_string());
                original.failed_domain = Some(failure);
                return Err(error);
            }
        };
        let domain_identity = domain.identity();
        original.domain = Some(domain);
        check_original_engine_entry(deadline, continuous)?;
        let domain = original
            .domain
            .take()
            .expect("original engine domain was retained");
        original.child = match original.profile.launch(domain, ENGINE_WORK) {
            Ok(child) => Some(child),
            Err(failure) => {
                original.failed_launch = Some(failure);
                return Err(io::Error::other("original sealed engine launch failed"));
            }
        };
        let child = original
            .child
            .as_mut()
            .expect("original sealed engine child");
        let pid = child
            .id()
            .ok_or_else(|| io::Error::other("missing engine PID"))?;
        let identity = match ProcessObserver::new(pid).snapshot(Instant::now()).counters {
            Metric::Known(counters) if counters.identity.pid == pid => counters.identity,
            _ => {
                return Err(io::Error::other(
                    "original sealed engine identity unavailable",
                ));
            }
        };
        let mut stdout = None;
        install_native_stdout(
            child.take_stdout(),
            &mut stdout,
            &mut original.close_uncertain,
        )?;
        original.stdout = Some(BoundPipeReader::new(
            stdout.ok_or_else(|| io::Error::other("original engine stdout missing"))?,
            owners.stdout.0,
            owners.stdout.1,
        ));
        let mut stderr = None;
        install_native_stderr(
            child.take_stderr(),
            &mut stderr,
            &mut original.close_uncertain,
        )?;
        original.stderr = Some(BoundPipeReader::new(
            stderr.ok_or_else(|| io::Error::other("original engine stderr missing"))?,
            owners.stderr.0,
            owners.stderr.1,
        ));
        let (stdout, stderr, exit_status) = tokio::time::timeout_at(deadline.into(), async {
            tokio::try_join!(
                read_bounded(original.stdout.as_mut().expect("retained engine stdout")),
                read_bounded(original.stderr.as_mut().expect("retained engine stderr")),
                async {
                    loop {
                        if let Some(status) = child.try_wait()? {
                            child.request_kill()?;
                            return Ok::<_, io::Error>(std::process::ExitStatus::from_raw(status));
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }
            )
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "original sealed engine cutoff"))??;
        if child.poll_exec_report()? != ExecReport::ClosedWithoutReportedError
            || !exit_status.success()
        {
            return Err(io::Error::other(
                "original sealed engine did not execute successfully",
            ));
        }
        let stdout_proof = SealedEngineCustody::close_drained_pipe(
            &mut original.stdout,
            stdout.len(),
            &mut original.close_uncertain,
        )?;
        let stderr_proof = SealedEngineCustody::close_drained_pipe(
            &mut original.stderr,
            stderr.len(),
            &mut original.close_uncertain,
        )?;
        while !child.try_close_native()? {
            check_original_engine_entry(deadline, None)?;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        original.profile.close_original_objects()?;
        Ok(ClosedCommand {
            stdout,
            stderr,
            root: FixedEngineRootClosed {
                identity,
                close_operation_id: owners.close,
                exit_status,
                stdout: stdout_proof,
                stderr: stderr_proof,
                session_closed: SessionClosed::OriginalSealedDomain(domain_identity),
                pidfd_closed: PidfdClosed,
                inherited_producer_file_owner_id: Some(producer.owner_id),
            },
        })
    }
    .await;
    result.map_err(|error| {
        let mut failure = FixedEngineNativeFailure::at(error, phase, None);
        failure.sealed_command = Some(original);
        failure
    })
}
