//! Daemon worker loop shared by translation, model jobs and transcription.
use crate::{state::AppState, subtitle_transcription::ManagedWorker};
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
    let mut slow_due = tokio::time::Instant::now();
    loop {
        if shutdown.is_cancelled() {
            return;
        }
        let translating = match boxed_worker_pass(|| {
            crate::subtitle_translation_app::worker_pass(&state, &shutdown)
        })
        .await
        {
            Ok(active) => active,
            Err(error) => {
                tracing::debug!(%error,"translation worker pass stopped");
                false
            }
        };
        let translating_text = match crate::subtitle_text_translation::manager::worker_pass(
            &super::text_worker(&state),
            &shutdown,
        )
        .await
        {
            Ok(active) => active,
            Err(error) => {
                tracing::debug!(%error,"text subtitle worker pass stopped");
                false
            }
        };
        if tokio::time::Instant::now() >= slow_due {
            if let Err(error) = boxed_worker_pass(|| model_pass(&state, &shutdown)).await {
                tracing::debug!(%error, "managed subtitle worker pass stopped");
            }
            if let Err(error) = state
                .store
                .supersede_whole_file_subtitle_jobs(crate::clock::clock_ms())
                .await
            {
                tracing::debug!(%error, "retiring old whole-file subtitle jobs stopped");
            }
            slow_due = tokio::time::Instant::now() + Duration::from_secs(15);
        }
        // Live translation demand is served each second; otherwise the loop
        // sleeps until the 15 s passes are due or a translation mutation wakes it.
        // Viewer work that just progressed wakes it at once
        // (`wake_after_viewer_progress`), so its next step skips the poll.
        let idle = if translating || translating_text {
            Duration::from_secs(1)
        } else {
            slow_due.saturating_duration_since(tokio::time::Instant::now())
        };
        tokio::select! { ()=shutdown.cancelled()=>return, ()=tokio::time::sleep(idle)=>{}, ()=state.subtitle_models.translation.wake.notified()=>{} }
    }
}
