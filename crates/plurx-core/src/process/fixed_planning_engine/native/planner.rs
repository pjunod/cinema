//! Live original custody for one current-image planner command.
use super::*;
use crate::adaptive_resources::runtime::planning_probe::{
    PLANNER_RECIPE_REPLY_MAX_BYTES, PLANNER_RECIPE_REQUEST_MAX_BYTES,
    PLANNER_WORKER_MAX_HELD_BYTES, PLANNER_WORKER_MAX_STORED_BYTES, PLANNER_WORKER_REPLY_BYTES,
    PLANNER_WORKER_REQUEST_HEADER_BYTES,
};
use crate::process::contained_launch::{
    FIXED_PLANNER_INPUT_MAX_BYTES, FIXED_PLANNER_RECIPE_INPUT_MAX_BYTES,
};
use std::fs::File;
use std::io::Write;

mod ipc;
mod raw_probe;
pub(crate) use raw_probe::{RawPlannerMode, RawProbePlanner};

pub(crate) const PLANNER_WORKER_LIMITS: (u64, u32) = (256 * 1024 * 1024, 1);
const PLANNER_WORK: ChildWork = ChildWork::background("fixed planner worker");

// This is separate from the request pages and reply transport. The daemon
// stages the recipe frame and typed inputs while the sealed request exists,
// then reconstructs bounded options, facts bindings and the returned plan.
const RECIPE_PARENT_SCRATCH_BYTES: u64 = 64 * 1024 + 64 * 1024 + 64 * 1024 + 64 * 1024;

const _: () = assert!(
    PLANNER_WORKER_REQUEST_HEADER_BYTES
        + PLANNER_WORKER_MAX_STORED_BYTES
        + PLANNER_WORKER_MAX_HELD_BYTES
        == FIXED_PLANNER_INPUT_MAX_BYTES as usize
);
const _: () =
    assert!(PLANNER_RECIPE_REQUEST_MAX_BYTES == FIXED_PLANNER_RECIPE_INPUT_MAX_BYTES as usize);

pub(crate) fn planner_worker_projection(recipe: bool) -> Option<(u64, u64)> {
    if recipe {
        worker_projection(
            FIXED_PLANNER_RECIPE_INPUT_MAX_BYTES,
            (PLANNER_RECIPE_REPLY_MAX_BYTES + 8) as u64,
            2,
        )
        .and_then(|(bytes, handles)| {
            Some((bytes.checked_add(RECIPE_PARENT_SCRATCH_BYTES)?, handles))
        })
    } else {
        worker_projection(FIXED_PLANNER_INPUT_MAX_BYTES, 0, 1)
    }
}

fn worker_projection(
    input_bytes: u64,
    output_bytes: u64,
    input_handles: u64,
) -> Option<(u64, u64)> {
    let profile = FiniteNativeProfile::fixed_planner_allowance()?;
    let frame = std::mem::size_of_val(&run_original(
        None,
        PlannerMode::Comparison,
        Instant::now(),
        None,
    ));
    Some((
        profile
            .requested_bytes
            // The sealed input is written in the parent before child entry.
            .checked_add(input_bytes.checked_add(4095)?)?
            .checked_add(output_bytes)?
            .checked_add((std::mem::size_of::<SealedPlannerWorker>() + frame) as u64)?,
        profile.handles.checked_add(input_handles)?,
    ))
}

pub(crate) struct SealedPlannerWorker {
    native: SealedEngineCustody,
    writable_input: Option<File>,
    input: Option<File>,
    pipe_ids: [(Uuid, Uuid); 2],
}

impl SealedPlannerWorker {
    pub(crate) fn new(input: Option<File>, pipe_ids: [(Uuid, Uuid); 2]) -> Self {
        Self {
            native: SealedEngineCustody::new(),
            writable_input: None,
            input,
            pipe_ids,
        }
    }

    pub(crate) async fn run(
        &mut self,
        factory: &NativeFactoryRef,
        deadline: Instant,
        continuous: Option<&crate::cluster::clock::ContinuousDeadline>,
    ) -> io::Result<[u8; PLANNER_WORKER_REPLY_BYTES]> {
        match run_original(
            Some((self, factory)),
            PlannerMode::Comparison,
            deadline,
            continuous,
        )
        .await?
        {
            PlannerReply::Comparison(reply) => Ok(reply),
            PlannerReply::Variable(_) => Err(io::Error::other("unexpected original planner reply")),
        }
    }

    pub(crate) async fn run_recipe(
        &mut self,
        factory: &NativeFactoryRef,
        deadline: Instant,
        continuous: Option<&crate::cluster::clock::ContinuousDeadline>,
        write_request: impl FnOnce(&mut dyn Write) -> io::Result<()> + Send,
    ) -> io::Result<Vec<u8>> {
        ipc::prepare_request(
            self,
            *b"PPW3",
            PLANNER_RECIPE_REQUEST_MAX_BYTES,
            deadline,
            continuous,
            write_request,
        )?;
        match run_original(
            Some((self, factory)),
            PlannerMode::Recipe,
            deadline,
            continuous,
        )
        .await?
        {
            PlannerReply::Variable(reply) => Ok(reply),
            PlannerReply::Comparison(_) => {
                Err(io::Error::other("unexpected original recipe reply"))
            }
        }
    }

    fn close_input(&mut self) -> io::Result<()> {
        let writable =
            close_request_file(&mut self.writable_input, &mut self.native.close_uncertain);
        let input = close_request_file(&mut self.input, &mut self.native.close_uncertain);
        writable.and(input)
    }

    pub(crate) async fn retry_cleanup(&mut self, deadline: Instant) -> io::Result<()> {
        let input = self.close_input();
        let native = self.native.retry_cleanup(deadline).await;
        input.and(native)
    }
}

fn close_request_file(slot: &mut Option<File>, close_uncertain: &mut bool) -> io::Result<()> {
    if let Some(input) = slot.take() {
        checked_close_owned_fd(input.into()).map_err(|(error, _)| {
            *close_uncertain = true;
            error
        })?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum PlannerMode {
    Comparison,
    Recipe,
    Raw(RawPlannerMode),
}

enum PlannerReply {
    Comparison([u8; PLANNER_WORKER_REPLY_BYTES]),
    Variable(Vec<u8>),
}

async fn run_original(
    original: Option<(&mut SealedPlannerWorker, &NativeFactoryRef)>,
    mode: PlannerMode,
    deadline: Instant,
    continuous: Option<&crate::cluster::clock::ContinuousDeadline>,
) -> io::Result<PlannerReply> {
    let (original, factory) =
        original.ok_or_else(|| io::Error::other("original planner worker custody missing"))?;
    check_original_engine_entry(deadline, continuous)?;
    let input = original
        .input
        .as_ref()
        .ok_or_else(|| io::Error::other("original sealed planner input missing"))?;
    match mode {
        PlannerMode::Recipe => original
            .native
            .profile
            .prepare_fixed_planner_recipe(input)?,
        PlannerMode::Comparison | PlannerMode::Raw(_) => {
            original.native.profile.prepare_fixed_planner(input)?
        }
    }
    check_original_engine_entry(deadline, continuous)?;
    factory.verify_finite_limits()?;
    let (memory, tasks) = match mode {
        PlannerMode::Comparison | PlannerMode::Recipe => PLANNER_WORKER_LIMITS,
        PlannerMode::Raw(raw) => raw.limits(),
    };
    let limits = NativeDomainLimits::new(memory, tasks)?;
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
        tokio::try_join!(read_reply(stdout, mode), expect_eof(stderr), async {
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
    mode: PlannerMode,
) -> io::Result<PlannerReply> {
    let reply = match mode {
        PlannerMode::Comparison => {
            let mut reply = [0; PLANNER_WORKER_REPLY_BYTES];
            reader.read_exact(&mut reply).await?;
            PlannerReply::Comparison(reply)
        }
        PlannerMode::Recipe => PlannerReply::Variable(
            ipc::read_bounded_reply(reader, *b"RCP1", PLANNER_RECIPE_REPLY_MAX_BYTES).await?,
        ),
        PlannerMode::Raw(mode) => PlannerReply::Variable(
            ipc::read_bounded_reply(reader, *b"RPR1", mode.max_reply_bytes()).await?,
        ),
    };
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
