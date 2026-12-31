//! Daemon worker lanes for translation, model jobs and transcription: one for
//! what a viewer waits on, one for everything nobody waits on.
use crate::{
    state::AppState, subtitle_text_translation::manager::Lane,
    subtitle_transcription::ManagedWorker, subtitle_translation::manager::FinishPass,
};
use std::{future::Future, pin::Pin, time::Duration};
use tokio_util::sync::CancellationToken;

pub(crate) fn managed(state: &AppState) -> ManagedWorker<'_> {
    ManagedWorker {
        worker: state.transcode.as_ref(),
        runtime_cache_dir: &state.runtime_cache_dir,
        node_id: &state.node_id,
    }
}

pub(crate) fn model_worker(state: &AppState) -> crate::subtitle_models::ModelWorker<'_> {
    crate::subtitle_models::ModelWorker {
        local: super::local_worker(state),
        cluster: &state.cluster,
    }
}

pub(crate) async fn model_pass(
    state: &AppState,
    shutdown: &CancellationToken,
) -> Result<(), plurx_core::error::StoreError> {
    crate::subtitle_models::worker_pass(&model_worker(state), shutdown).await
}

// Build large worker futures outside run's poll frame. In debug builds their
// construction temporaries would otherwise stay in that frame during polling.
#[inline(never)]
fn boxed_worker_pass<F: Future>(make_pass: impl FnOnce() -> F) -> Pin<Box<F>> {
    Box::pin(make_pass())
}

pub(crate) async fn run(state: AppState, shutdown: CancellationToken) {
    let root = managed(&state)
        .scratch_cache()
        .join("subtitle-transcription");
    if let Ok(mut entries) = tokio::fs::read_dir(&root).await {
        for _ in 0..32 {
            let Ok(Some(entry)) = entries.next_entry().await else {
                break;
            };
            if entry.file_name().to_string_lossy().starts_with("attempt-") {
                let _ = tokio::fs::remove_dir_all(entry.path()).await;
            }
        }
    }
    tokio::join!(
        boxed_worker_pass(|| viewer_lane(&state, &shutdown)),
        boxed_worker_pass(|| background_lane(&state, &shutdown)),
    );
}

/// Scheduling, and the work a viewer waits on. Nothing here may run work that
/// nobody waits on: a viewer's request would sit behind it, outside the
/// capacity queue that makes background speech yield.
async fn viewer_lane(state: &AppState, shutdown: &CancellationToken) {
    while !shutdown.is_cancelled() {
        let translating = match boxed_worker_pass(|| {
            crate::subtitle_translation_app::worker_pass(state, shutdown)
        })
        .await
        {
            Ok(active) => active,
            Err(error) => {
                tracing::debug!(%error,"translation worker pass stopped");
                false
            }
        };
        let translating_text = text_pass(state, Lane::Viewer, shutdown).await;
        if !idle(state, shutdown, translating || translating_text).await {
            return;
        }
    }
}

/// Finishing titles whose viewer has left, model operations and retirement.
async fn background_lane(state: &AppState, shutdown: &CancellationToken) {
    let mut slow_due = tokio::time::Instant::now();
    while !shutdown.is_cancelled() {
        let finish = match boxed_worker_pass(|| {
            crate::subtitle_translation_app::finish_pass(state, shutdown)
        })
        .await
        {
            Ok(finish) => finish,
            Err(error) => {
                tracing::debug!(%error,"subtitle finish pass stopped");
                FinishPass::Blocked
            }
        };
        let translation = &state.subtitle_models.translation;
        if finish == FinishPass::Ran {
            // The viewer lane schedules the title's next range.
            translation.wake.notify_one();
        }
        let translating_text = text_pass(state, Lane::Background, shutdown).await;
        if tokio::time::Instant::now() >= slow_due {
            if let Err(error) = boxed_worker_pass(|| model_pass(state, shutdown)).await {
                tracing::debug!(%error, "managed subtitle worker pass stopped");
            }
            if let Err(error) = state
                .store
                .supersede_whole_file_subtitle_jobs(crate::clock::clock_ms())
                .await
            {
                tracing::debug!(%error, "retiring old whole-file subtitle jobs stopped");
            }
            slow_due = tokio::time::Instant::now() + PASS_INTERVAL;
        }
        let pause = background_pause(
            finish,
            translating_text,
            slow_due.saturating_duration_since(tokio::time::Instant::now()),
        );
        tokio::select! {
            () = shutdown.cancelled() => return,
            () = translation.background_wake.notified() => {}
            () = tokio::time::sleep(pause) => {}
        }
    }
}

async fn text_pass(state: &AppState, lane: Lane, shutdown: &CancellationToken) -> bool {
    match crate::subtitle_text_translation::manager::worker_pass(
        &super::text_worker(state),
        lane,
        shutdown,
    )
    .await
    {
        Ok(active) => active,
        Err(error) => {
            tracing::debug!(%error,"text subtitle worker pass stopped");
            false
        }
    }
}

/// The cadence of the model pass and of a lane with nothing to do.
const PASS_INTERVAL: Duration = Duration::from_secs(15);

/// Wait between background passes: a second after work, so a title keeps
/// moving; five while a finish waits for a disk reader, or ended without
/// progress, which nothing here can hurry; otherwise until the model pass is due. Newly queued work ends
/// the wait (`background_wake`).
fn background_pause(finish: FinishPass, translating_text: bool, slow: Duration) -> Duration {
    let wanted = match finish {
        FinishPass::Ran => Duration::from_secs(1),
        _ if translating_text => Duration::from_secs(1),
        FinishPass::Blocked => Duration::from_secs(5),
        FinishPass::Idle => PASS_INTERVAL,
    };
    wanted.min(slow)
}

/// Wait between viewer passes. Live translation demand is served each second;
/// otherwise the lane sleeps for [`PASS_INTERVAL`] or until a translation
/// mutation wakes it. Only this lane waits on the wake, which reaches one
/// waiter. Viewer work that just progressed wakes it at once
/// (`wake_after_viewer_progress`), so its next step skips the poll.
/// Returns false when the daemon is stopping.
async fn idle(state: &AppState, shutdown: &CancellationToken, translating: bool) -> bool {
    let idle = if translating {
        Duration::from_secs(1)
    } else {
        PASS_INTERVAL
    };
    tokio::select! {
        () = shutdown.cancelled() => false,
        () = tokio::time::sleep(idle) => true,
        () = state.subtitle_models.translation.wake.notified() => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// The audio and text workers wake the very notification this loop
    /// waits on: after viewer progress the next pass starts at once, while
    /// a run without progress leaves the loop on its one-second poll.
    #[tokio::test]
    async fn viewer_progress_wakes_the_daemon_loop_and_failure_keeps_its_poll() {
        let root = crate::test_tempdir().expect("owned worker fixture");
        let directory = root.path().to_path_buf();
        let state = crate::test_state::new(
            "test".into(),
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("SQLite schema")),
            crate::dirs::Dirs {
                artwork: directory.join("artwork"),
                transcode: directory.join("transcode"),
                cache: directory.join("cache"),
                subs: directory.join("subs"),
                runtime_cache: directory.join("runtime"),
                renditions: directory.join("renditions"),
            },
            "worker-loop".into(),
            Default::default(),
            Default::default(),
            Arc::new(crate::logbuf::LogBuffer::new(64)),
        );
        let shutdown = CancellationToken::new();
        let pass =
            || tokio::time::timeout(Duration::from_millis(300), idle(&state, &shutdown, true));
        let audio = super::super::manager_inputs(&state);
        let text = super::super::text_worker(&state);
        crate::subtitle_translation::manager::wake_after_viewer_progress(
            &audio.worker.models.translation.wake,
            false,
        );
        assert!(pass().await.is_err(), "no progress keeps the poll");
        crate::subtitle_translation::manager::wake_after_viewer_progress(
            &audio.worker.models.translation.wake,
            true,
        );
        assert_eq!(pass().await, Ok(true), "a bound source or published core");
        crate::subtitle_translation::manager::wake_after_viewer_progress(
            &text.local.models.translation.wake,
            true,
        );
        assert_eq!(pass().await, Ok(true), "a published text slice");
        assert!(pass().await.is_err(), "one early pass per step");
        shutdown.cancel();
        assert_eq!(pass().await, Ok(false));
    }

    #[test]
    fn a_finish_waiting_for_a_reader_does_not_spin() {
        let slow = Duration::from_secs(12);
        assert_eq!(background_pause(FinishPass::Ran, false, slow).as_secs(), 1);
        assert_eq!(
            background_pause(FinishPass::Blocked, true, slow).as_secs(),
            1
        );
        assert_eq!(
            background_pause(FinishPass::Blocked, false, slow).as_secs(),
            5
        );
        assert_eq!(background_pause(FinishPass::Idle, false, slow), slow);
    }
}
