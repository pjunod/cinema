use super::{profile, selected_file_capability, AppState};
use crate::ai_subtitles::{selection, settings::Settings};
use crate::api_error::ApiError;
use crate::subtitle_downloads;
use plurx_core::{
    domain::{AudioStream, MediaFile},
    error::StoreError,
    store::{
        subtitle_translation::{digest, recipe_key, SourceRevision, SpeechTask},
        subtitle_translation_mutation::{TranslationAction, TranslationMutation},
        subtitle_translation_read::{TranslationQuery, TranslationRead},
    },
};
use serde_json::Value;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const CURSOR_KEY: &str = "subtitles.ai.schedule_cursor.v1";
const PROVIDER_SCAN: &str = "subtitles.ai.provider_scan.v1";

/// Candidate file IDs are traversed in order. This bounded checkpoint also
/// covers the one file the compute cursor has not passed when its queue is full.
#[derive(serde::Serialize, serde::Deserialize)]
struct ProviderScan {
    first_file_id: i64,
    last_file_id: i64,
    wrapped_through: i64,
    through: SourceRevision,
    expires_at: i64,
}

impl ProviderScan {
    fn covers(&self, source: &SourceRevision, now: i64) -> bool {
        if self.expires_at <= now {
            return false;
        }
        if source.file_id == self.through.file_id {
            return source == &self.through;
        }
        source.file_id <= self.wrapped_through
            || (self.first_file_id..=self.last_file_id).contains(&source.file_id)
    }

    fn advance(previous: Option<Self>, source: SourceRevision, now: i64) -> Self {
        let id = source.file_id;
        if let Some(mut scan) = previous.filter(|scan| scan.expires_at > now) {
            if id < scan.first_file_id {
                // The catalog wrapped before the negative results expired.
                scan.wrapped_through = scan.wrapped_through.max(id);
            } else {
                scan.last_file_id = scan.last_file_id.max(id);
            }
            scan.through = source;
            scan
        } else {
            Self {
                first_file_id: id,
                last_file_id: id,
                wrapped_through: 0,
                through: source,
                expires_at: now + 86400,
            }
        }
    }
}

/// Item requests and the library sweep use the same durable operation as
/// playback, with no viewer window attached.
pub(crate) async fn start_finish_only(
    state: &AppState,
    file: &MediaFile,
    audio: &AudioStream,
    language: String,
    task: SpeechTask,
    requester: i64,
) -> Result<Value, ApiError> {
    if !(plurx_core::store::background_jobs_transcription::whisper_language(&language)
        || (requester == 0 && language == "auto"))
    {
        return Err(ApiError::BadRequest("Unsupported spoken language".into()));
    }
    let quality = crate::ai_subtitles::settings::read_store(state.store.as_ref())
        .await?
        .settings
        .quality;
    let profile = profile::for_quality(task, quality);
    let clock = selected_file_capability(state.store.as_ref(), file, audio.index)
        .await
        .map_err(|reason| ApiError::BadRequest(reason.into()))?;
    let source = SourceRevision {
        file_id: file.id,
        source_size: file.size,
        source_mtime: file.mtime,
    };
    let existing = state
        .store
        .read_subtitle_translation(TranslationRead {
            user_id: requester,
            now_ms: crate::clock::clock_ms(),
            query: TranslationQuery::RecipeOperation {
                recipe_key: recipe_key(
                    &source,
                    &profile,
                    audio.index,
                    &language,
                    clock.duration_ms,
                )?,
            },
        })
        .await?
        .pop();
    // A sweep revisits the catalog. Its durable recipe already names the
    // promise, so a visit needs neither a new idempotency receipt nor a
    // different producer on which to re-create it.
    if let Some(op) = &existing {
        if op["finish"] == 1
            || matches!(
                op["state"].as_str(),
                Some("failed" | "stopped" | "complete")
            )
        {
            return Ok(
                serde_json::json!({"outcome":"already_scheduled","operation_id":op["operation_id"]}),
            );
        }
    }
    let worker = match existing
        .as_ref()
        .and_then(|op| op["target_node_id"].as_str())
    {
        Some(target) => target.to_owned(),
        None => super::eligible_worker(state, file, &profile).await?,
    };
    let action = TranslationAction::Create {
        source,
        profile,
        audio_index: audio.index,
        spoken_language: language,
        duration_ms: clock.duration_ms,
        target_node_id: worker,
        playback_id: String::new(),
        position_ms: 0,
        playback_rate: 1.0,
        paused: false,
        finish: true,
        continuity_id: None,
    };
    let now = crate::clock::clock_ms();
    let result = state
        .store
        .mutate_subtitle_translation(TranslationMutation {
            user_id: requester,
            request_id: uuid::Uuid::new_v4().to_string(),
            request_digest: digest(&action)?,
            now_ms: now,
            intent_expires_at_ms: now.saturating_add(60_000),
            action,
        })
        .await?;
    if result["outcome"] == "accepted" {
        state.subtitle_models.translation.wake.notify_one();
    }
    Ok(result)
}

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
        super::manager::reconcile_peer_finishes(state).await?;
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
    let cursor = state
        .store
        .get_setting(CURSOR_KEY)
        .await?
        .and_then(|cursor| cursor.parse::<i64>().ok())
        .unwrap_or(0);
    let publisher = lease.publisher(state.store.as_ref());
    let now = crate::clock::clock_ms() / 1000;
    let provider_enabled = settings.download_match
        && subtitle_downloads::configured(state)
            .await
            .map_err(|_| StoreError::Task("subtitle provider settings unavailable".into()))?;
    let mut checked: Option<ProviderScan> = state
        .store
        .get_setting(PROVIDER_SCAN)
        .await?
        .and_then(|raw| serde_json::from_str(&raw).ok());
    let mut provider_ready = state
        .store
        .get_setting(subtitle_downloads::NEXT_RUN)
        .await?
        .and_then(|next| next.parse::<i64>().ok())
        .is_none_or(|next| next <= now);
    let mut reserved_page = false;
    let ids = state.store.subtitle_candidate_file_ids(cursor, 8).await?;
    let mut next = if ids.is_empty() { 0 } else { cursor };
    for id in ids {
        if shutdown.is_cancelled() {
            break;
        }
        if let Some(mut file) = state.store.get_file(id).await?.filter(|file| file.size > 0) {
            let revision = SourceRevision {
                file_id: file.id,
                source_size: file.size,
                source_mtime: file.mtime,
            };
            if state
                .store
                .ai_subtitle_excluded_from_schedule(revision.clone())
                .await?
            {
                next = id;
                continue;
            }
            if provider_enabled
                && selection::existing_english(&file).is_none()
                && !checked
                    .as_ref()
                    .is_some_and(|scan| scan.covers(&revision, now))
            {
                if !provider_ready {
                    break;
                }
                if !reserved_page {
                    // Reserve the same provider cooldown as the download-only
                    // scheduler before contacting the remote service.
                    publisher
                        .put_setting(
                            subtitle_downloads::NEXT_RUN,
                            &subtitle_downloads::next_provider_attempt(now, None).to_string(),
                        )
                        .await?;
                    reserved_page = true;
                }
                if let Err(error) = search(id).await {
                    publisher
                        .put_setting(
                            subtitle_downloads::NEXT_RUN,
                            &subtitle_downloads::next_provider_attempt(
                                crate::clock::clock_ms() / 1000,
                                Some(&error),
                            )
                            .to_string(),
                        )
                        .await?;
                    provider_ready = false;
                } else {
                    let scan = ProviderScan::advance(checked.take(), revision.clone(), now);
                    publisher
                        .put_setting(
                            PROVIDER_SCAN,
                            &serde_json::to_string(&scan)
                                .map_err(|error| StoreError::Task(error.to_string()))?,
                        )
                        .await?;
                    checked = Some(scan);
                }
                let Some(latest) = state.store.get_file(id).await? else {
                    next = id;
                    continue;
                };
                if latest.size != revision.source_size || latest.mtime != revision.source_mtime {
                    break;
                }
                file = latest;
            }
            if selection::existing_english(&file).is_some() {
                next = id;
                continue;
            }
            if settings.translate_text && schedule_text(state, &file).await {
                next = id;
                continue;
            }
            if let Some(audio) = settings.from_audio.then(|| candidate(&file)).flatten() {
                match start_finish_only(
                    state,
                    &file,
                    audio,
                    "auto".into(),
                    SpeechTask::TranslateToEnglish,
                    0,
                )
                .await
                {
                    Ok(result)
                        if matches!(
                            result["outcome"].as_str(),
                            Some("accepted" | "already_scheduled" | "stopped" | "source_changed")
                        ) => {}
                    Ok(_) => break,
                    Err(error) => {
                        tracing::debug!(
                            file_id = id,
                            ?error,
                            "AI subtitle sweep source unavailable"
                        )
                    }
                }
            }
        }
        next = id;
    }
    if next != cursor {
        publisher.put_setting(CURSOR_KEY, &next.to_string()).await?;
    }
    Ok(())
}

async fn schedule_text(state: &AppState, file: &MediaFile) -> bool {
    for candidate in selection::candidates(file, selection::Route::Text, None) {
        let selection::Source::Text(track, language) = candidate else {
            continue;
        };
        if crate::subtitle_text_translation::api::schedule(state, file, track.index, language)
            .await
            .is_ok()
        {
            return true;
        }
    }
    false
}

fn candidate(file: &MediaFile) -> Option<&AudioStream> {
    if !crate::subtitle_transcription::eligible(file) {
        return None;
    }
    file.audio_streams
        .iter()
        .find(|track| track.default)
        .or_else(|| file.audio_streams.first())
}
