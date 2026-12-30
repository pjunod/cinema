//! A spawned child that is reaped before what it was admitted under is
//! released.
//!
//! [`super::spawn_job_owned`] hands back a plain `tokio::process::Child` and
//! its [`ChildJob`]. When the task holding them is aborted or times out, both
//! drop: `kill_on_drop` sends the signal and Tokio's orphan queue reaps the
//! child later, but whatever CPU permit the task held is a local of the same
//! future and is released at once. Admission then undercounts a process that
//! may still be alive: killed but not reaped, or slow to die in uninterruptible
//! I/O on a stalled mount.
//!
//! [`ReapedChild`] owns the child, its job and the spawning task's
//! original-work keeper ([`bounded::original_keeper`]). A child that was
//! waited to its exit releases all three at once. A child dropped before that
//! is killed and handed, with its job and keeper, to a detached reaper: the
//! keeper (and so the permit behind it) is released only after the leader is
//! reaped, and a failed reap or a missing runtime is reported to it instead.
//!
//! The release follows the leader's reap alone, unlike [`bounded`]'s owned
//! child, which may own a process group and reports `CollectorDropped`. A
//! child spawned here is one process (FFmpeg, FFprobe, a probe or a Dolby
//! Vision conversion tool) that starts no others, so the leader's reap is the
//! whole of its work. A conversion tool does lead a group, so that it can be
//! paused; dropping it still signals the leader alone. A child
//! that never dies keeps its keeper for as long as it exists, which is the
//! fail-closed answer. A keeper whose `requires_group_quiescence` is true is
//! still released at the leader's reap: owners that need group quiescence use
//! the bounded primitive.

use std::io;
use std::sync::Arc;

use super::bounded::{self, OriginalWorkKeeper, OriginalWorkUncertainty};
use super::{ChildJob, ChildWork};

/// A child, its job and the keeper it was spawned under. See the module docs.
pub struct ReapedChild {
    child: Option<tokio::process::Child>,
    job: Option<ChildJob>,
    keeper: Option<Arc<dyn OriginalWorkKeeper>>,
    /// Guards the owner asked to keep until the child is reaped
    /// ([`ReapedChild::hold_until_reaped`]).
    held: Vec<Box<dyn std::any::Any + Send>>,
    /// Set once `wait` returned the exit status: nothing is left to reap.
    reaped: bool,
    #[cfg(test)]
    reaper_done: Option<tokio::sync::oneshot::Sender<()>>,
}

/// [`super::spawn_job_owned`], keeping the spawning task's original-work
/// keeper until the child is reaped.
pub fn spawn_job_reaped(
    command: &mut tokio::process::Command,
    work: ChildWork,
) -> io::Result<ReapedChild> {
    let (child, job) = super::spawn_job_owned(command, work)?;
    Ok(ReapedChild {
        child: Some(child),
        job: Some(job),
        keeper: bounded::original_keeper(),
        held: Vec::new(),
        reaped: false,
        #[cfg(test)]
        reaper_done: None,
    })
}

impl ReapedChild {
    fn child(&mut self) -> &mut tokio::process::Child {
        self.child
            .as_mut()
            .expect("a ReapedChild holds its child until it is dropped")
    }

    /// Wait for the child to exit. Once it has, dropping this releases the
    /// job and keeper at once.
    pub async fn wait(&mut self) -> io::Result<std::process::ExitStatus> {
        let status = self.child().wait().await?;
        self.reaped = true;
        Ok(status)
    }

    /// `tokio::process::Child::wait_with_output` over a borrowed child, so a
    /// cancelled caller still leaves the child here for the reaper.
    pub async fn wait_with_output(mut self) -> io::Result<std::process::Output> {
        use tokio::io::AsyncReadExt;
        async fn read_all<R: tokio::io::AsyncRead + Unpin>(pipe: Option<R>) -> io::Result<Vec<u8>> {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                pipe.read_to_end(&mut bytes).await?;
            }
            Ok(bytes)
        }
        let stdout = self.child().stdout.take();
        let stderr = self.child().stderr.take();
        let (status, stdout, stderr) =
            tokio::try_join!(self.wait(), read_all(stdout), read_all(stderr))?;
        Ok(std::process::Output {
            status,
            stdout,
            stderr,
        })
    }

    /// Check whether the child has exited without waiting; an exited child
    /// is reaped by this call.
    pub fn try_wait(&mut self) -> io::Result<Option<std::process::ExitStatus>> {
        let status = self.child().try_wait()?;
        if status.is_some() {
            self.reaped = true;
        }
        Ok(status)
    }

    /// Kill the child and wait for it to exit.
    pub async fn kill(&mut self) -> io::Result<()> {
        self.child().kill().await?;
        self.reaped = true;
        Ok(())
    }

    /// Keep `guard` (a permit, a slot, a lane guard) until the child is
    /// reaped: dropped with the child once it has exited, or by the reaper
    /// after the reap if the child is dropped before that. Unlike the
    /// keeper, a guard has no way to record uncertainty: off a runtime, or
    /// after the reaper's wait fails, it is released with the child unreaped.
    pub fn hold_until_reaped<T: Send + 'static>(&mut self, guard: T) {
        self.held.push(Box::new(guard));
    }

    /// Take the child's stderr pipe, if it was piped.
    pub fn take_stderr(&mut self) -> Option<tokio::process::ChildStderr> {
        self.child().stderr.take()
    }

    /// Take the child's stdout pipe, if it was piped.
    pub fn take_stdout(&mut self) -> Option<tokio::process::ChildStdout> {
        self.child().stdout.take()
    }

    /// The child's process id, while it has not been reaped.
    pub fn id(&mut self) -> Option<u32> {
        self.child().id()
    }
}

impl Drop for ReapedChild {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let job = self.job.take();
        let held = std::mem::take(&mut self.held);
        let keeper = self.keeper.take();
        // A child that already exited but was never waited is reaped here, so
        // it needs no reaper and reports no uncertainty, on a runtime or off.
        if self.reaped || matches!(child.try_wait(), Ok(Some(_))) {
            drop(child);
            drop(job);
            drop(held);
            drop(keeper);
            return;
        }
        let _ = child.start_kill();
        #[cfg(test)]
        let reaper_done = self.reaper_done.take();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            // Off a runtime nothing can wait for the child: it was signalled
            // above, and the keeper is told its work outlived us.
            if let Some(keeper) = &keeper {
                keeper.retain_uncertainty(OriginalWorkUncertainty::RuntimeUnavailable);
            }
            drop(child);
            drop(job);
            drop(held);
            drop(keeper);
            return;
        };
        // On a runtime that is shutting down or no longer driven, this task
        // may be cancelled before it runs: the child, job and keeper then drop
        // with the runtime, unreported, as `bounded`'s owned child does.
        runtime.spawn(async move {
            // The job outlives the leader's wait: on Windows its close kills
            // what is left of the tree only after the leader is gone.
            if let Err(error) = child.wait().await {
                tracing::warn!(%error, "reaping an abandoned child failed");
                if let Some(keeper) = &keeper {
                    keeper.retain_uncertainty(OriginalWorkUncertainty::LeaderReapFailed);
                }
            }
            drop(child);
            drop(job);
            drop(held);
            drop(keeper);
            #[cfg(test)]
            if let Some(done) = reaper_done {
                let _ = done.send(());
            }
        });
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
    use std::time::Duration;

    /// Records, as it is released, whether its child was already reaped: an
    /// unreaped child (even a zombie) still answers signal 0.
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

    fn keeper() -> (Arc<dyn OriginalWorkKeeper>, Probe) {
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

    fn sleeper() -> tokio::process::Command {
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args(["-c", "exec sleep 30"]).kill_on_drop(true);
        command
    }

    fn work() -> ChildWork {
        ChildWork::background("reaped child test")
    }

    #[tokio::test]
    async fn an_abandoned_child_keeps_its_keeper_until_it_is_reaped() {
        let (keeper, probe) = keeper();
        let held = Arc::downgrade(&keeper);
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        bounded::with_original_work_keeper(keeper, async {
            let mut child = spawn_job_reaped(&mut sleeper(), work()).expect("child");
            let pid = child.id().expect("pid");
            probe
                .pid
                .store(i32::try_from(pid).expect("pid fits"), Ordering::SeqCst);
            child.reaper_done = Some(done_tx);
            // Abandoned mid-wait, as a timed-out or yielded caller is.
            let _ = tokio::time::timeout(Duration::from_millis(50), child.wait()).await;
        })
        .await;
        tokio::time::timeout(Duration::from_secs(10), done_rx)
            .await
            .expect("reaped promptly")
            .expect("reaper finished");
        assert!(held.upgrade().is_none(), "released once reaped");
        assert!(
            probe.released_after_reap.load(Ordering::SeqCst),
            "the keeper was released only after its child was reaped"
        );
        assert!(probe.uncertainty.lock().expect("probe").is_empty());
    }

    #[tokio::test]
    async fn a_held_guard_is_released_only_after_the_abandoned_child_is_reaped() {
        // The guard is the Holder itself, with no task keeper in scope.
        let (guard, probe) = keeper();
        let held = Arc::downgrade(&guard);
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        {
            let mut child = spawn_job_reaped(&mut sleeper(), work()).expect("child");
            assert!(child.keeper.is_none(), "no task keeper is in scope");
            let pid = child.id().expect("pid");
            probe
                .pid
                .store(i32::try_from(pid).expect("pid fits"), Ordering::SeqCst);
            child.hold_until_reaped(guard);
            child.reaper_done = Some(done_tx);
        }
        tokio::time::timeout(Duration::from_secs(10), done_rx)
            .await
            .expect("reaped promptly")
            .expect("reaper finished");
        assert!(held.upgrade().is_none(), "released once reaped");
        assert!(
            probe.released_after_reap.load(Ordering::SeqCst),
            "the guard was released only after its child was reaped"
        );
    }

    #[tokio::test]
    async fn a_waited_child_releases_its_keeper_with_no_reaper() {
        let (keeper, probe) = keeper();
        let held = Arc::downgrade(&keeper);
        bounded::with_original_work_keeper(keeper, async {
            let mut command = tokio::process::Command::new("/bin/sh");
            command.args(["-c", "exit 3"]);
            let output = spawn_job_reaped(&mut command, work())
                .expect("child")
                .wait_with_output()
                .await
                .expect("output");
            assert_eq!(output.status.code(), Some(3));
        })
        .await;
        assert!(held.upgrade().is_none(), "nothing was left to reap");
        assert!(probe.uncertainty.lock().expect("probe").is_empty());
    }

    #[test]
    fn a_child_dropped_off_the_runtime_tells_its_keeper() {
        let (keeper, probe) = keeper();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let child = runtime.block_on(bounded::with_original_work_keeper(keeper, async {
            spawn_job_reaped(&mut sleeper(), work()).expect("child")
        }));
        // Dropped on a thread with no runtime entered, as at shutdown.
        drop(child);
        assert_eq!(
            *probe.uncertainty.lock().expect("probe"),
            vec![OriginalWorkUncertainty::RuntimeUnavailable]
        );
        drop(runtime);
    }

    #[tokio::test]
    async fn the_output_helpers_reap_a_cancelled_child_before_releasing_its_keeper() {
        let dir = std::env::temp_dir().join(format!("reaped-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        for status_only in [false, true] {
            let pid_file = dir.join(format!("pid-{status_only}"));
            let _ = std::fs::remove_file(&pid_file);
            let (keeper, probe) = keeper();
            let held = Arc::downgrade(&keeper);
            let script = format!("echo $$ > {}; exec sleep 30", pid_file.display());
            let run = bounded::with_original_work_keeper(keeper, async move {
                let mut command = tokio::process::Command::new("/bin/sh");
                command.args(["-c", &script]).kill_on_drop(true);
                if status_only {
                    let _ = super::super::status_job_owned(&mut command, work()).await;
                } else {
                    let _ = super::super::output_job_owned(&mut command, work()).await;
                }
            });
            assert!(
                tokio::time::timeout(Duration::from_millis(300), run)
                    .await
                    .is_err(),
                "the child outlives its caller's budget"
            );
            // Read before this task yields again: on this current-thread
            // runtime the reaper cannot have run, so a keeper released at the
            // drop (the old helpers) sees no pid and fails the check below.
            let pid: i32 = std::fs::read_to_string(&pid_file)
                .expect("the child published its pid")
                .trim()
                .parse()
                .expect("pid");
            probe.pid.store(pid, Ordering::SeqCst);
            tokio::time::timeout(Duration::from_secs(10), async {
                while held.upgrade().is_some() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("released once the cancelled child is reaped");
            assert!(
                probe.released_after_reap.load(Ordering::SeqCst),
                "status_only={status_only}: the keeper was released before its child was reaped"
            );
            assert!(probe.uncertainty.lock().expect("probe").is_empty());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
