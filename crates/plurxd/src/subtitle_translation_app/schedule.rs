//! Daemon orchestration for the leased library sweep.
use super::AppState;
use crate::ai_subtitles::{selection, settings::Settings};
use crate::api_error::ApiError;
use crate::subtitle_downloads;
use plurx_core::{domain::MediaFile, error::StoreError};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub(crate) async fn run(state: AppState, shutdown: CancellationToken) {
    let mut ticks = tokio::time::interval(Duration::from_secs(60));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = shutdown.cancelled() => return,
            _ = ticks.tick() => {}
        }
        if let Err(error) = sweep(&state, &shutdown).await {
            tracing::debug!(%error, "AI subtitle library sweep stopped");
        }
    }
}

async fn sweep(state: &AppState, shutdown: &CancellationToken) -> Result<(), StoreError> {
    let settings = crate::ai_subtitles::settings::read_store(state.store.as_ref())
        .await
        .map_err(|_| StoreError::Task("ai_subtitles_settings_unavailable".into()))?;
    if !settings.settings.from_audio
        && !(settings.settings.translate_text && settings.settings.ahead_of_time)
    {
        return Ok(());
    }
    if !state
        .jobs
        .execution_authority()
        .may_execute_job(plurx_core::store::background_jobs::JobKind::SubtitleTranslationPrepare)
        .await
    {
        return Ok(());
    }
    if settings.settings.from_audio {
        super::reconcile_peer_finishes(state).await?;
    }
    if !settings.settings.ahead_of_time {
        return Ok(());
    }
    let Some(lease) = state
        .jobs
        .acquire_job(subtitle_downloads::AUTOMATIC_LEASE.into())
        .await?
    else {
        return Ok(());
    };
    let lost = lease.loss_token();
    let result = tokio::select! {
        _=shutdown.cancelled()=>Ok(()),
        _=lost.cancelled()=>Ok(()),
        result=sweep_with_lease(state,&lease,shutdown,&settings.settings,|id| subtitle_downloads::try_english_match(state,id))=>result,
    };
    lease.release().await?;
    result
}

pub(crate) async fn sweep_with_lease<F: std::future::Future<Output = Result<(), ApiError>>>(
    state: &AppState,
    lease: &plurxd_base::job_lease::ActiveJobLease,
    shutdown: &CancellationToken,
    settings: &Settings,
    search: impl Fn(i64) -> F,
) -> Result<(), StoreError> {
    crate::subtitle_translation::sweep::scan(
        &super::local_worker(state),
        lease,
        shutdown,
        settings,
        search,
        subtitle_downloads::configured(state),
        state,
    )
    .await
}

#[async_trait::async_trait]
impl crate::subtitle_translation::sweep::TextScheduler for AppState {
    async fn schedule_text(&self, file: &MediaFile) -> bool {
        for candidate in selection::candidates(file, selection::Route::Text, None) {
            let selection::Source::Text(track, language) = candidate else {
                continue;
            };
            if crate::subtitle_text_translation::api::schedule(
                &super::text_worker(self),
                file,
                track.index,
                language,
            )
            .await
            .is_ok()
            {
                return true;
            }
        }
        false
    }
}
