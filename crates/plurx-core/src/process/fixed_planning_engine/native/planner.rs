//! Live original custody for one current-image planner command.
use super::*;
use crate::adaptive_resources::runtime::planning_probe::{
    PLANNER_WORKER_MAX_HELD_BYTES, PLANNER_WORKER_MAX_STORED_BYTES, PLANNER_WORKER_REPLY_BYTES,
    PLANNER_WORKER_REQUEST_HEADER_BYTES,
};
use crate::process::contained_launch::FIXED_PLANNER_INPUT_MAX_BYTES;
use std::fs::File;

pub(crate) const PLANNER_WORKER_LIMITS: (u64, u32) = (256 * 1024 * 1024, 1);
const PLANNER_WORK: ChildWork = ChildWork::background("fixed planner worker");
const _: () = assert!(
    PLANNER_WORKER_REQUEST_HEADER_BYTES
        + PLANNER_WORKER_MAX_STORED_BYTES
        + PLANNER_WORKER_MAX_HELD_BYTES
        == FIXED_PLANNER_INPUT_MAX_BYTES as usize
);

pub(crate) fn planner_worker_projection() -> Option<(u64, u64)> {
    let profile = FiniteNativeProfile::fixed_planner_allowance()?;
    let frame = std::mem::size_of_val(&run_original(None, Instant::now(), None));
    Some((
        profile
            .requested_bytes
            // The sealed input is written in the parent before child entry.
            .checked_add(FIXED_PLANNER_INPUT_MAX_BYTES + 4095)?
            .checked_add((std::mem::size_of::<SealedPlannerWorker>() + frame) as u64)?,
        profile.handles.checked_add(1)?,
    ))
}

pub(crate) struct SealedPlannerWorker {
    native: SealedEngineCustody,
    input: Option<File>,
    pipe_ids: [(Uuid, Uuid); 2],
}

impl SealedPlannerWorker {
    pub(crate) fn new(input: File, pipe_ids: [(Uuid, Uuid); 2]) -> Self {
        Self {
            native: SealedEngineCustody::new(),
            input: Some(input),
            pipe_ids,
        }
    }

    pub(crate) async fn run(
        &mut self,
        factory: &NativeFactoryRef,
        deadline: Instant,
        continuous: Option<&crate::cluster::clock::ContinuousDeadline>,
    ) -> io::Result<[u8; PLANNER_WORKER_REPLY_BYTES]> {
        run_original(Some((self, factory)), deadline, continuous).await
    }

    fn close_input(&mut self) -> io::Result<()> {
        if let Some(input) = self.input.take() {
            checked_close_owned_fd(input.into()).map_err(|(error, _)| {
                self.native.close_uncertain = true;
                error
            })?;
        }
        Ok(())
    }

    pub(crate) async fn retry_cleanup(&mut self, deadline: Instant) -> io::Result<()> {
        let input = self.close_input();
        let native = self.native.retry_cleanup(deadline).await;
        input.and(native)
    }
}

async fn run_original(
    original: Option<(&mut SealedPlannerWorker, &NativeFactoryRef)>,
    deadline: Instant,
    continuous: Option<&crate::cluster::clock::ContinuousDeadline>,
) -> io::Result<[u8; PLANNER_WORKER_REPLY_BYTES]> {
    let (original, factory) =
        original.ok_or_else(|| io::Error::other("original planner worker custody missing"))?;
    check_original_engine_entry(deadline, continuous)?;
    original.native.profile.prepare_fixed_planner(
        original
            .input
            .as_ref()
            .ok_or_else(|| io::Error::other("original sealed planner input missing"))?,
    )?;
    check_original_engine_entry(deadline, continuous)?;
    factory.verify_finite_limits()?;
    let limits = NativeDomainLimits::new(PLANNER_WORKER_LIMITS.0, PLANNER_WORKER_LIMITS.1)?;
    let root = factory.root()?;
    check_original_engine_entry(deadline, continuous)?;
    let native = &mut original.native;
    native.domain = match root.create_domain(limits) {
        Ok(domain) => Some(domain),
        Err(failure) => {
            native.failed_domain = Some(failure);
            return Err(io::Error::other("original planner domain creation failed"));
        }
    };
    check_original_engine_entry(deadline, continuous)?;
    let domain = native
        .domain
        .take()
        .ok_or_else(|| io::Error::other("original planner domain missing"))?;
    native.child = match native.profile.launch(domain, PLANNER_WORK) {
        Ok(child) => Some(child),
        Err(failure) => {
            native.failed_launch = Some(failure);
            return Err(io::Error::other("original planner launch failed"));
        }
    };
    let child = native
        .child
        .as_mut()
        .ok_or_else(|| io::Error::other("original planner child missing"))?;
    let [(stdout_owner, stdout_close), (stderr_owner, stderr_close)] = original.pipe_ids;
    let mut stdout = None;
    install_native_stdout(
        child.take_stdout(),
        &mut stdout,
        &mut native.close_uncertain,
    )?;
    native.stdout = Some(BoundPipeReader::new(
        stdout.ok_or_else(|| io::Error::other("original planner stdout missing"))?,
        stdout_owner,
        stdout_close,
    ));
    let mut stderr = None;
    install_native_stderr(
        child.take_stderr(),
        &mut stderr,
        &mut native.close_uncertain,
    )?;
    native.stderr = Some(BoundPipeReader::new(
        stderr.ok_or_else(|| io::Error::other("original planner stderr missing"))?,
        stderr_owner,
        stderr_close,
    ));

    let (reply, (), status) = tokio::time::timeout_at(deadline.into(), async {
        let stdout = &mut native
            .stdout
            .as_mut()
            .ok_or_else(|| io::Error::other("original planner stdout missing"))?
            .reader;
        let stderr = &mut native
            .stderr
            .as_mut()
            .ok_or_else(|| io::Error::other("original planner stderr missing"))?
            .reader;
        tokio::try_join!(read_reply(stdout), expect_eof(stderr), async {
            loop {
                if let Some(status) = child.try_wait()? {
                    child.request_kill()?;
                    return Ok::<_, io::Error>(std::process::ExitStatus::from_raw(status));
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "original planner worker cutoff"))??;
    if child.poll_exec_report()? != ExecReport::ClosedWithoutReportedError || !status.success() {
        return Err(io::Error::other(
            "original planner did not execute successfully",
        ));
    }

    // Both bounded readers reached EOF. These closes are live custody
    // checks only. They mint no probe, engine, or journal receipt.
    SealedEngineCustody::close_pipe(&mut native.stdout, &mut native.close_uncertain)?;
    SealedEngineCustody::close_pipe(&mut native.stderr, &mut native.close_uncertain)?;
    while !child.try_close_native()? {
        check_original_engine_entry(deadline, None)?;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    native.child = None;
    native.profile.close_original_objects()?;
    original.close_input()?;
    check_original_engine_entry(deadline, None)?;
    Ok(reply)
}

async fn read_reply(
    reader: &mut (impl tokio::io::AsyncRead + Unpin),
) -> io::Result<[u8; PLANNER_WORKER_REPLY_BYTES]> {
    let mut reply = [0; PLANNER_WORKER_REPLY_BYTES];
    reader.read_exact(&mut reply).await?;
    expect_eof(reader).await?;
    Ok(reply)
}

async fn expect_eof(reader: &mut (impl tokio::io::AsyncRead + Unpin)) -> io::Result<()> {
    if reader.read(&mut [0]).await? == 0 {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "original planner output exceeded its fixed bound",
        ))
    }
}
