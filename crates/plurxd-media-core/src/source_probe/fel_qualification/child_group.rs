//! One qualification pipe graph, paused and retired as one physical owner.
//!
//! What the graph was admitted under is released only after its children
//! are reaped: the spawning task's original-work keeper (the title job's
//! admission), captured at start, and the guards the owner hands to
//! [`Group::hold_until_reaped`] (the measurement's reconstruction slot and
//! admission extension). [`Group::close`] releases them after its reap; a
//! group dropped before that (an abandoned measurement) hands them to a
//! detached reaper that releases them after the same reap.
use plurx_core::process::{
    bounded::{
        self, source_group_quiescent as verified_group, source_pause_controller, ChildPauseGuard,
        OriginalWorkKeeper, OriginalWorkUncertainty,
    },
    ChildJob, ChildWork,
};
use std::{future::Future, io, process::ExitStatus, sync::Arc, time::Duration};
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

pub(super) struct Group {
    id: i32,
    guard: Option<ChildPauseGuard>,
    children: Vec<Child>,
    jobs: Vec<ChildJob>,
    /// The spawning task's original-work keeper, kept until the reap.
    keeper: Option<Arc<dyn OriginalWorkKeeper>>,
    /// Guards kept until the reap ([`Group::hold_until_reaped`]).
    held: Vec<Box<dyn std::any::Any + Send + Sync>>,
    #[cfg(test)]
    reaper_done: Option<tokio::sync::oneshot::Sender<()>>,
}
impl Group {
    #[cfg(test)]
    pub(super) async fn start(
        command: &mut Command,
        cancel: &CancellationToken,
        work: ChildWork,
    ) -> Result<Self, String> {
        Self::start_inner(command, cancel, work, None).await
    }
    pub(super) async fn start_with_manifest(
        command: &mut Command,
        cancel: &CancellationToken,
        work: ChildWork,
        manifest: std::sync::Arc<crate::producer_spawn::DescriptorManifest>,
    ) -> Result<Self, String> {
        Self::start_inner(command, cancel, work, Some(manifest)).await
    }
    async fn start_inner(
        command: &mut Command,
        cancel: &CancellationToken,
        work: ChildWork,
        manifest: Option<std::sync::Arc<crate::producer_spawn::DescriptorManifest>>,
    ) -> Result<Self, String> {
        // One enlistment owns both pipe partners. A second enlistment between
        // spawns could wait for a pause that the first unmonitored child cannot acknowledge.
        let guard = match source_pause_controller() {
            Some(controller) => Some(controller.enlist(cancel).await.map_err(|e| e.to_string())?),
            None => None,
        };
        command.process_group(0);
        let (child, job) = match manifest {
            Some(manifest) => crate::producer_spawn::with_manifest(&manifest, command, |command| {
                plurx_core::process::spawn_job_owned(command, work)
            }),
            None => plurx_core::process::spawn_job_owned(command, work),
        }
        .map_err(|e| e.to_string())?;
        let id = i32::try_from(child.id().ok_or("qualification child has no PID")?)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            id,
            guard,
            children: vec![child],
            jobs: vec![job],
            // Read on the caller's task, where the job's admission is scoped.
            keeper: bounded::original_keeper(),
            held: Vec::new(),
            #[cfg(test)]
            reaper_done: None,
        })
    }
    /// Keep `guard` (the measurement's slot and extension) until every child
    /// of this group is reaped: released by [`Group::close`] after its reap,
    /// or by the detached reaper if the group is dropped first. A guard has
    /// no way to record uncertainty: off a runtime it is released with the
    /// children unreaped (they were signalled), as the keeper is told.
    pub(super) fn hold_until_reaped<T: Send + Sync + 'static>(&mut self, guard: T) {
        self.held.push(Box::new(guard));
    }
    /// Fires once a dropped group's reaper has released what it held.
    #[cfg(test)]
    pub(super) fn on_reaped(&mut self) -> tokio::sync::oneshot::Receiver<()> {
        let (done, reaped) = tokio::sync::oneshot::channel();
        self.reaper_done = Some(done);
        reaped
    }
    #[cfg(test)]
    pub(super) fn add(&mut self, command: &mut Command, work: ChildWork) -> Result<(), String> {
        self.add_inner(command, work, None)
    }
    pub(super) fn add_with_manifest(
        &mut self,
        command: &mut Command,
        work: ChildWork,
        manifest: &std::sync::Arc<crate::producer_spawn::DescriptorManifest>,
    ) -> Result<(), String> {
        self.add_inner(command, work, Some(manifest))
    }
    fn add_inner(
        &mut self,
        command: &mut Command,
        work: ChildWork,
        manifest: Option<&std::sync::Arc<crate::producer_spawn::DescriptorManifest>>,
    ) -> Result<(), String> {
        command.process_group(self.id);
        let (child, job) = match manifest {
            Some(manifest) => crate::producer_spawn::with_manifest(manifest, command, |command| {
                plurx_core::process::spawn_job_owned(command, work)
            }),
            None => plurx_core::process::spawn_job_owned(command, work),
        }
        .map_err(|e| e.to_string())?;
        let pid = child.id().ok_or("qualification partner has no PID")? as i32;
        self.children.push(child);
        self.jobs.push(job);
        // Neither leader has been waited/reaped, so the original PGID cannot
        // be recycled while a partner is joined or a signal is issued.
        // SAFETY: getpgid only observes this owned, unreaped child identifier.
        if unsafe { libc::getpgid(pid) } != self.id {
            return Err("qualification pipe partner did not join its owned group".into());
        }
        Ok(())
    }
    pub(super) fn parts(&mut self) -> (Option<&ChildPauseGuard>, i32, &mut [Child]) {
        (self.guard.as_ref(), self.id, &mut self.children)
    }
    pub(super) async fn close(mut self) -> Vec<io::Result<ExitStatus>> {
        kill(self.id, &mut self.children);
        wait_dead(self.id).await;
        let mut statuses = Vec::new();
        for child in &mut self.children {
            statuses.push(Ok(reap_owned(child).await));
        }
        // No signal or group lookup follows reap: the pinned generation ends here.
        self.id = 0;
        self.children.clear();
        self.jobs.clear();
        // What the graph was admitted under goes only now, after the reap.
        self.held.clear();
        drop(self.keeper.take());
        drop(self.guard.take());
        statuses
    }
}
async fn reap_owned(child: &mut Child) -> ExitStatus {
    let mut failures = 0u32;
    loop {
        match child.wait().await {
            Ok(status) => return status,
            Err(error) => {
                // Fail closed: the group's owner keeps whatever it holds (for
                // a measurement, the node's FEL reconstruction slot and the
                // title job's extension) until this child is waited. Logged
                // once, then every minute, not on every retry.
                if failures.is_multiple_of(600) {
                    tracing::error!(%error, failures, "FEL group child join failed; retaining the group's owner and what it holds");
                }
                failures = failures.saturating_add(1);
                let _ = child.start_kill();
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}
fn kill(id: i32, children: &mut [Child]) {
    if id > 0 {
        // The unreaped group leader pins this exact generation.
        // SAFETY: the unreaped owned leader pins this process-group identity.
        unsafe {
            libc::kill(-id, libc::SIGKILL);
        }
    }
    for child in children {
        let _ = child.start_kill();
    }
}
impl Drop for Group {
    fn drop(&mut self) {
        if self.id <= 0 {
            return;
        }
        kill(self.id, &mut self.children);
        let id = self.id;
        let mut children = std::mem::take(&mut self.children);
        let jobs = std::mem::take(&mut self.jobs);
        let guard = self.guard.take();
        let held = std::mem::take(&mut self.held);
        let keeper = self.keeper.take();
        #[cfg(test)]
        let reaper_done = self.reaper_done.take();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            // Off a runtime nothing can wait for the group: it was signalled
            // above. Unless every leader has already exited (and is reaped
            // here), the keeper is told its work outlived us.
            let all_reaped = children
                .iter_mut()
                .all(|child| matches!(child.try_wait(), Ok(Some(_))));
            if !all_reaped {
                if let Some(keeper) = &keeper {
                    keeper.retain_uncertainty(OriginalWorkUncertainty::RuntimeUnavailable);
                }
            }
            drop(children);
            drop(jobs);
            drop(held);
            drop(keeper);
            drop(guard);
            return;
        };
        // Cooperative callers await close. This fallback retains the pause
        // guard, process registrations, held guards and keeper until the
        // group is verified dead and every leader is reaped. On a runtime
        // that is shutting down this task may never run: they then drop
        // with the runtime, as `ReapedChild`'s reaper does.
        runtime.spawn(async move {
            wait_dead(id).await;
            for child in &mut children {
                reap_owned(child).await;
            }
            drop(children);
            drop(jobs);
            drop(held);
            drop(keeper);
            drop(guard);
            #[cfg(test)]
            if let Some(done) = reaper_done {
                let _ = done.send(());
            }
        });
    }
}
pub(super) async fn wait_dead(id: i32) {
    while !verified_group(id, false).await.unwrap_or(false) {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}
pub(super) async fn supervise<T>(
    guard: Option<&ChildPauseGuard>,
    id: i32,
    cancel: &CancellationToken,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    match guard {
        Some(guard) => tokio::select! {
            result = guard.run_group(id as u32, super::STAGE_DEADLINE, async { work.await.map_err(io::Error::other) }) => result.map_err(|e| e.to_string()),
            () = cancel.cancelled() => Err("FEL qualification was preempted or cancelled".into()),
        },
        None => super::supervised(cancel, work).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

    /// Records, as it is released, whether the group leader was already
    /// reaped: an unreaped child (even a zombie) still answers signal 0.
    struct Holder {
        pid: Arc<AtomicI32>,
        released_after_reap: Arc<AtomicBool>,
        uncertainty: Arc<std::sync::Mutex<Vec<OriginalWorkUncertainty>>>,
    }
    impl OriginalWorkKeeper for Holder {
        fn retain_uncertainty(&self, reason: OriginalWorkUncertainty) {
            self.uncertainty.lock().expect("holder").push(reason);
        }
    }
    impl Drop for Holder {
        fn drop(&mut self) {
            let pid = self.pid.load(Ordering::SeqCst);
            // SAFETY: signal 0 only probes whether the pid exists.
            let gone = pid > 0 && unsafe { libc::kill(pid, 0) != 0 };
            self.released_after_reap.store(gone, Ordering::SeqCst);
        }
    }
    struct Probe {
        pid: Arc<AtomicI32>,
        released_after_reap: Arc<AtomicBool>,
        uncertainty: Arc<std::sync::Mutex<Vec<OriginalWorkUncertainty>>>,
    }
    fn holder() -> (Arc<Holder>, Probe) {
        let probe = Probe {
            pid: Arc::new(AtomicI32::new(0)),
            released_after_reap: Arc::new(AtomicBool::new(false)),
            uncertainty: Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        let holder = Holder {
            pid: Arc::clone(&probe.pid),
            released_after_reap: Arc::clone(&probe.released_after_reap),
            uncertainty: Arc::clone(&probe.uncertainty),
        };
        (Arc::new(holder), probe)
    }
    fn sleeper() -> Command {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "sleep 30 & wait"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command
    }
    async fn start(probe: &Probe) -> Group {
        let mut group = Group::start(
            &mut sleeper(),
            &CancellationToken::new(),
            ChildWork::background("FEL child group reap test"),
        )
        .await
        .expect("start group");
        let (_, id, _) = group.parts();
        probe.pid.store(id, Ordering::SeqCst);
        group
    }

    #[tokio::test]
    async fn a_dropped_group_releases_its_held_guard_only_after_the_reap() {
        let (guard, probe) = holder();
        let held = Arc::downgrade(&guard);
        let mut group = start(&probe).await;
        group.hold_until_reaped(guard);
        let reaped = group.on_reaped();
        drop(group);
        assert!(held.upgrade().is_some(), "not released at the drop");
        tokio::time::timeout(Duration::from_secs(10), reaped)
            .await
            .expect("reaped promptly")
            .expect("reaper finished");
        assert!(held.upgrade().is_none(), "released once reaped");
        assert!(
            probe.released_after_reap.load(Ordering::SeqCst),
            "the guard was released only after the group leader was reaped"
        );
    }

    #[tokio::test]
    async fn a_closed_group_releases_its_held_guard_only_after_the_reap() {
        let (guard, probe) = holder();
        let held = Arc::downgrade(&guard);
        let mut group = start(&probe).await;
        group.hold_until_reaped(guard);
        group.close().await;
        assert!(held.upgrade().is_none(), "released by close");
        assert!(
            probe.released_after_reap.load(Ordering::SeqCst),
            "close released the guard only after the group leader was reaped"
        );
    }

    #[tokio::test]
    async fn a_dropped_group_keeps_its_task_keeper_until_the_reap() {
        let (keeper, probe) = holder();
        let held = Arc::downgrade(&keeper);
        // The scope returns the reap receiver unawaited on purpose: the group
        // is dropped first, and the test then awaits the detached reaper.
        #[allow(clippy::async_yields_async)]
        let reaped = bounded::with_original_work_keeper(keeper, async {
            let mut group = start(&probe).await;
            assert!(group.keeper.is_some(), "captured from the task scope");
            group.on_reaped()
            // Dropped here, abandoned as a panicking or aborted owner is.
        })
        .await;
        tokio::time::timeout(Duration::from_secs(10), reaped)
            .await
            .expect("reaped promptly")
            .expect("reaper finished");
        assert!(held.upgrade().is_none(), "released once reaped");
        assert!(
            probe.released_after_reap.load(Ordering::SeqCst),
            "the keeper was released only after the group leader was reaped"
        );
        assert!(probe.uncertainty.lock().expect("probe").is_empty());
    }

    #[test]
    fn a_group_dropped_off_the_runtime_tells_its_keeper_and_does_not_panic() {
        let (keeper, probe) = holder();
        let held = Arc::downgrade(&keeper);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let keeper: Arc<dyn OriginalWorkKeeper> = keeper;
        let group = runtime.block_on(bounded::with_original_work_keeper(keeper, start(&probe)));
        // Dropped on a thread with no runtime entered, as at shutdown.
        drop(group);
        // The drop kills the leader and looks for its exit once. A leader that
        // is already gone was reaped, so nothing outlived the group and the
        // keeper hears nothing. Any other leader is reported.
        let reported = probe.uncertainty.lock().expect("probe").clone();
        if reported.is_empty() {
            assert!(
                probe.released_after_reap.load(Ordering::SeqCst),
                "the keeper was told nothing about a leader that was not reaped"
            );
        } else {
            assert_eq!(reported, vec![OriginalWorkUncertainty::RuntimeUnavailable]);
        }
        assert!(held.upgrade().is_none(), "nothing is left to hold it");
        drop(runtime);
    }
}
