//! Fixed document and HEVC parser slots carried by the original FFprobe task.
use super::{ipc, *};
use std::sync::OnceLock;
use tokio::sync::Mutex;

#[derive(Clone, Copy, Debug)]
pub(crate) enum RawPlannerMode {
    SourceDocument,
    HevcConfiguration,
}

impl RawPlannerMode {
    fn slot(self) -> usize {
        match self {
            Self::SourceDocument => 0,
            Self::HevcConfiguration => 1,
        }
    }

    fn max_request_bytes(self) -> usize {
        let max = match self {
            Self::SourceDocument => 16 * 1024 * 1024,
            Self::HevcConfiguration => 256 * 1024,
        };
        max + 16 * 1024
    }

    pub(super) fn max_reply_bytes(self) -> usize {
        match self {
            Self::SourceDocument => 16 * 1024 * 1024 + 16 * 1024,
            Self::HevcConfiguration => 528,
        }
    }

    fn request_magic(self) -> [u8; 4] {
        match self {
            Self::SourceDocument => *b"RPD1",
            Self::HevcConfiguration => *b"RPH1",
        }
    }

    pub(super) fn limits(self) -> (u64, u32) {
        match self {
            Self::SourceDocument => PLANNER_WORKER_LIMITS,
            Self::HevcConfiguration => (32 * 1024 * 1024, 1),
        }
    }
}

struct RawPlannerCutoff {
    deadline: Instant,
    continuous: Option<crate::cluster::clock::ContinuousDeadline>,
}

struct RawPlannerSlot {
    pipe_ids: [(Uuid, Uuid); 2],
    state: RawPlannerState,
}

enum RawPlannerState {
    Planned,
    Retained(Box<SealedPlannerWorker>),
    Replied,
    Retired,
}

struct RawProbeScope {
    factory: NativeFactoryRef,
    admitted_deadline: Instant,
    cutoff: OnceLock<RawPlannerCutoff>,
    slots: Mutex<[Option<RawPlannerSlot>; 2]>,
}

#[derive(Clone)]
pub(crate) struct RawProbePlanner(Arc<RawProbeScope>);

impl std::fmt::Debug for RawProbePlanner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RawProbePlanner")
            .field("native_pending", &self.native_pending())
            .finish_non_exhaustive()
    }
}

fn planned_modes(refinement: bool) -> impl Iterator<Item = RawPlannerMode> {
    std::iter::once(RawPlannerMode::SourceDocument)
        .chain(refinement.then_some(RawPlannerMode::HevcConfiguration))
}

impl RawProbePlanner {
    /// Native leaves may leave memory charged after checked removal. Return
    /// their additive kernel caps separately from parent profile/IPC storage.
    pub(crate) fn projection(refinement: bool) -> Option<(u64, u64, u64)> {
        let scope =
            (std::mem::size_of::<RawProbeScope>() + 2 * std::mem::size_of::<usize>()) as u64;
        // Separate parent scratch for the bounded catalog and fact codecs.
        // The returned document takes ownership of the same reply allocation.
        const TYPED_CONTROL_BYTES: u64 = 16 * 1024;
        planned_modes(refinement).try_fold((0u64, scope, 0u64), |(native, bytes, handles), mode| {
            let input = u64::try_from(mode.max_request_bytes()).ok()?;
            if input > FIXED_PLANNER_INPUT_MAX_BYTES {
                return None;
            }
            let (setup_bytes, setup_handles) =
                worker_projection(input, mode.max_reply_bytes() as u64, 2)?;
            Some((
                native.checked_add(mode.limits().0)?,
                bytes
                    .checked_add(setup_bytes)?
                    .checked_add(TYPED_CONTROL_BYTES)?,
                handles.checked_add(setup_handles)?,
            ))
        })
    }

    pub(crate) fn new(
        factory: NativeFactoryRef,
        refinement: bool,
        admitted_deadline: Instant,
    ) -> Self {
        let mut slots = [None, None];
        for mode in planned_modes(refinement) {
            slots[mode.slot()] = Some(RawPlannerSlot {
                pipe_ids: std::array::from_fn(|_| (Uuid::new_v4(), Uuid::new_v4())),
                state: RawPlannerState::Planned,
            });
        }
        Self(Arc::new(RawProbeScope {
            factory,
            admitted_deadline,
            cutoff: OnceLock::new(),
            slots: Mutex::new(slots),
        }))
    }

    pub(crate) fn retain_cutoff(
        &self,
        deadline: Instant,
        continuous: Option<crate::cluster::clock::ContinuousDeadline>,
    ) -> io::Result<()> {
        let deadline = deadline.min(self.0.admitted_deadline);
        let deadline = match continuous.as_ref() {
            Some(limit) => deadline.min(
                limit
                    .monotonic_cutoff()
                    .map_err(|_| raw_planner_timeout())?,
            ),
            None => deadline,
        };
        check_original_engine_entry(deadline, continuous.as_ref())?;
        self.0
            .cutoff
            .set(RawPlannerCutoff {
                deadline,
                continuous,
            })
            .map_err(|_| io::Error::other("original raw planner cutoff already retained"))
    }

    pub(crate) async fn run(
        &self,
        mode: RawPlannerMode,
        deadline: Instant,
        write_request: impl FnOnce(&mut dyn Write) -> io::Result<()> + Send,
    ) -> io::Result<Vec<u8>> {
        let cutoff = self
            .0
            .cutoff
            .get()
            .ok_or_else(|| io::Error::other("original raw planner cutoff missing"))?;
        let deadline = deadline.min(cutoff.deadline);
        let continuous = cutoff.continuous.as_ref();
        let mut slots = tokio::time::timeout_at(deadline.into(), self.0.slots.lock())
            .await
            .map_err(|_| raw_planner_timeout())?;
        check_original_engine_entry(deadline, continuous)?;
        if matches!(mode, RawPlannerMode::HevcConfiguration)
            && !slots[0]
                .as_ref()
                .is_some_and(|slot| matches!(slot.state, RawPlannerState::Replied))
        {
            return Err(io::Error::other(
                "original raw planner document did not close",
            ));
        }
        let slot = slots[mode.slot()]
            .as_mut()
            .filter(|slot| matches!(slot.state, RawPlannerState::Planned))
            .ok_or_else(|| io::Error::other("original raw planner slot unavailable"))?;
        slot.state =
            RawPlannerState::Retained(Box::new(SealedPlannerWorker::new(None, slot.pipe_ids)));
        let RawPlannerState::Retained(original) = &mut slot.state else {
            return Err(io::Error::other("original raw planner owner unavailable"));
        };
        ipc::prepare_request(
            original,
            mode.request_magic(),
            mode.max_request_bytes(),
            deadline,
            continuous,
            write_request,
        )?;
        match run_original(
            Some((original.as_mut(), &self.0.factory)),
            PlannerMode::Raw(mode),
            deadline,
            continuous,
        )
        .await?
        {
            PlannerReply::Variable(reply) => {
                slot.state = RawPlannerState::Replied;
                Ok(reply)
            }
            PlannerReply::Comparison(_) => Err(ipc::invalid_worker_frame()),
        }
    }

    pub(crate) fn native_pending(&self) -> bool {
        self.0.slots.try_lock().map_or(true, |slots| {
            slots
                .iter()
                .flatten()
                .any(|slot| matches!(slot.state, RawPlannerState::Retained(_)))
        })
    }

    pub(crate) fn document_replied(&self) -> bool {
        self.0.slots.try_lock().is_ok_and(|slots| {
            slots[0]
                .as_ref()
                .is_some_and(|slot| matches!(slot.state, RawPlannerState::Replied))
        })
    }

    /// Called by the original P book only once the original probe task has
    /// joined, including an aborted/panicked task whose stack no longer exists.
    pub(crate) async fn retry_cleanup(&self, deadline: Instant) -> io::Result<()> {
        let mut slots = tokio::time::timeout_at(deadline.into(), self.0.slots.lock())
            .await
            .map_err(|_| raw_planner_timeout())?;
        for slot in slots.iter_mut().flatten() {
            if let RawPlannerState::Retained(original) = &mut slot.state {
                original.retry_cleanup(deadline).await?;
                slot.state = RawPlannerState::Retired;
            }
        }
        Ok(())
    }
}

fn raw_planner_timeout() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "original raw planner deadline elapsed",
    )
}
