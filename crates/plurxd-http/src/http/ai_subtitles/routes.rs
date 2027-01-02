use crate::ai_subtitles::{
    self,
    selection::{self, stored_track},
    settings,
};
use crate::{
    http::{ai_subtitles::text_start, error::ApiError, extract::AuthUser},
    state::AppState,
};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use plurx_core::{
    domain::{MediaFile, User},
    store::{
        ai_subtitles::{AudioFallback, Intent, IntentAccess, IntentRoute, JoiningWork},
        background_jobs::JobPayload,
        subtitle_translation::{digest, SourceRevision, SpeechTask},
        subtitle_translation_mutation::{TranslationAction, TranslationMutation},
        subtitle_translation_read::{TranslationQuery, TranslationRead},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
pub(crate) struct Options {
    target: Option<String>,
    audio_index: Option<i64>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Start {
    request_id: String,
    target: String,
    #[serde(default)]
    route: selection::Route,
    spoken_language: Option<String>,
    quality: Option<settings::Quality>,
    audio_index: Option<i64>,
    playback_id: Option<String>,
    position_ms: Option<i64>,
}

fn source(file: &MediaFile) -> SourceRevision {
    SourceRevision {
        file_id: file.id,
        source_size: file.size,
        source_mtime: file.mtime,
    }
}

fn conflict(code: &'static str, message: &str) -> ApiError {
    ApiError::typed(axum::http::StatusCode::CONFLICT, code, message)
}

fn now() -> i64 {
    crate::clock::clock_ms()
}

fn audio_quality(quality: settings::Quality, viewer: bool) -> settings::Quality {
    match (quality, viewer) {
        (settings::Quality::Best, true) => settings::Quality::Balanced,
        (quality, _) => quality,
    }
}

pub(crate) async fn start(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(file_id): Path<i64>,
    Json(input): Json<Start>,
) -> Result<Json<Value>, ApiError> {
    english(Some(&input.target))?;
    if uuid::Uuid::parse_str(&input.request_id).is_err()
        || input
            .playback_id
            .as_deref()
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_err())
        || input
            .position_ms
            .is_some_and(|position| !(0..=14_400_000).contains(&position))
    {
        return Err(ApiError::BadRequest(
            "Invalid AI subtitle request identity or position".into(),
        ));
    }
    let language = input
        .spoken_language
        .as_deref()
        .map(crate::subtitle_transcription::normalized_language);
    if language.as_ref().is_some_and(|language| {
        !plurx_core::store::background_jobs_transcription::whisper_language(language)
    }) || (language.is_some() && input.route == selection::Route::Text)
    {
        return Err(ApiError::BadRequest(
            "Choose a supported spoken language for audio subtitles".into(),
        ));
    }
    let fingerprint = digest(&json!({"file_id":file_id,"request":input}))?;
    let mut file = file(&state, file_id).await?;
    let mut intent = state
        .store
        .ai_subtitle_intent(
            user.id,
            now(),
            IntentAccess::Request {
                request_id: input.request_id.clone(),
            },
        )
        .await?;
    if intent.is_none() {
        ai_subtitles::may_start(state.store.as_ref(), &user).await?;
        let options = settings::read_store(state.store.as_ref()).await?.settings;
        if input.quality.is_some() && input.route != selection::Route::Audio {
            return Err(ApiError::BadRequest(
                "Choose the audio route to override AI quality".into(),
            ));
        }
        if input.route == selection::Route::Text
            && !file.subtitle_streams.is_empty()
            && !file
                .subtitle_streams
                .iter()
                .any(|track| plurx_core::tracks::is_text_subtitle(&track.codec))
        {
            return Err(ApiError::typed(
                StatusCode::BAD_REQUEST,
                "subtitle_not_text",
                "Only a text subtitle can be translated; available tracks are images or have no decoder",
            ));
        }
        let matched = if options.download_match
            && input.route == selection::Route::Auto
            && language.is_none()
        {
            if selection::existing_english(&file).is_none() {
                if let Err(error) =
                    crate::subtitle_downloads::try_english_match(&state, file.id).await
                {
                    tracing::debug!(
                        target: "plurxd::ai_subtitles::routes",
                        file_id = file.id,
                        code = error.code(),
                        "Automatic subtitle match unavailable"
                    );
                }
            }
            file = state
                .store
                .get_file(file.id)
                .await?
                .filter(|latest| source(latest) == source(&file))
                .ok_or_else(|| conflict("source_changed", "The media source changed"))?;
            selection::existing_english(&file)
        } else {
            None
        };
        let quality = audio_quality(
            input.quality.unwrap_or(options.quality),
            input.playback_id.is_some() || input.position_ms.is_some(),
        );
        let mut audio_fallback = None;
        let (route, track_index, language, text_input_sha256) = if let Some(index) = matched {
            (IntentRoute::Download, index, None, None)
        } else {
            let requested = if language.is_some() {
                selection::Route::Audio
            } else {
                input.route
            };
            let mut chosen = None;
            let choices = selection::candidates(&file, requested, input.audio_index);
            let text_ready = options.translate_text
                && choices
                    .iter()
                    .any(|candidate| candidate.route() == selection::Route::Text)
                && crate::subtitle_text_translation::workers(
                    &crate::subtitle_translation_app::text_worker(&state),
                )
                .await?
                .iter()
                .any(|worker| worker["status"] == "verified");
            let audio = choices.iter().find_map(|choice| match choice {
                selection::Source::Audio(track, _) if options.from_audio => Some(track.index),
                _ => None,
            });
            for choice in &choices {
                match choice {
                    selection::Source::Text(track, language) if text_ready => {
                        // One that is unusable, or whose extraction just failed,
                        // is passed over: the next choice may still work.
                        if let Ok(bytes) = crate::subtitle_text_translation::cached_input_bytes(
                            &crate::subtitle_translation_app::text_worker(&state),
                            &file,
                            track.index,
                        )
                        .await
                        {
                            if let Some(track_index) = audio {
                                audio_fallback = Some(AudioFallback {
                                    track_index,
                                    speech_profile_id:
                                        crate::subtitle_translation::profile::for_quality(
                                            SpeechTask::TranslateToEnglish,
                                            quality,
                                        )
                                        .id()?,
                                });
                            }
                            // Before the receipt exists: the job may be
                            // submitted only after this answer.
                            if quota_blocks(&state, &user, &file, choice, quality).await? {
                                return Err(ai_subtitles::busy());
                            }
                            chosen = Some((
                                IntentRoute::Text,
                                track.index,
                                Some(language.clone()),
                                bytes.map(|bytes| hex::encode(Sha256::digest(bytes))),
                            ));
                            break;
                        }
                    }
                    selection::Source::Audio(track, _) if options.from_audio => {
                        chosen = Some((IntentRoute::Audio, track.index, language.clone(), None));
                        break;
                    }
                    _ => {}
                }
            }
            chosen.ok_or_else(|| {
                conflict(
                    "no_capable_node",
                    "No enabled AI subtitle route can use the available tracks",
                )
            })?
        };
        let speech_profile_id = if route == IntentRoute::Audio {
            let task = if language.as_deref() == Some("en") {
                SpeechTask::Transcribe
            } else {
                SpeechTask::TranslateToEnglish
            };
            Some(crate::subtitle_translation::profile::for_quality(task, quality).id()?)
        } else {
            None
        };
        let id = uuid::Uuid::new_v4().to_string();
        let issued_at_ms = now();
        intent = state
            .store
            .ai_subtitle_intent(
                user.id,
                issued_at_ms,
                IntentAccess::Reserve {
                    request_id: input.request_id.clone(),
                    intent: Box::new(Intent {
                        playback_id: input
                            .playback_id
                            .clone()
                            .or_else(|| input.position_ms.map(|_| id.clone())),
                        id,
                        digest: fingerprint.clone(),
                        source: source(&file),
                        route,
                        track_index,
                        speech_profile_id,
                        language,
                        position_ms: input.position_ms.unwrap_or(0),
                        issued_at_ms,
                        producer_id: None,
                        stored_track_id: matched
                            .and_then(|index| file.downloaded_subtitle(index))
                            .map(|caption| caption.stable_id()),
                        text_input_sha256,
                        viewer_released: false,
                        preparation: None,
                        preparation_failed: None,
                        audio_fallback,
                    }),
                },
            )
            .await?;
    }
    let mut intent = intent.ok_or_else(|| {
        conflict(
            "request_conflict",
            "This subtitle request could not be reserved",
        )
    })?;
    if intent.digest != fingerprint {
        return Err(conflict(
            "request_conflict",
            "This request ID was already used for a different action",
        ));
    }
    if intent.source != source(&file) {
        return Err(conflict("source_changed", "The media source changed"));
    }
    if intent.producer_id.is_none() {
        let producer_id = match intent.route {
            IntentRoute::Download => {
                return Ok(Json(operation(&state, &user, &file, &intent).await?));
            }
            IntentRoute::Text => {
                let cached = crate::subtitle_text_translation::cached_input_bytes(
                    &crate::subtitle_translation_app::text_worker(&state),
                    &file,
                    intent.track_index,
                )
                .await;
                if matches!(cached, Ok(None)) {
                    text_start::resume(&state, &user, &file, &intent);
                } else {
                    intent = match text_start::link(&state, &user, &file, &intent).await {
                        Ok(intent) => intent,
                        Err(error) => {
                            // Refused now: nothing may start it later.
                            text_start::fail(&state, &user, &intent, &error).await?;
                            return Err(error);
                        }
                    };
                }
                return Ok(Json(operation(&state, &user, &file, &intent).await?));
            }
            IntentRoute::Audio => start_audio(&state, &user, &file, &intent, false).await?,
        };
        let id = intent.id.clone();
        intent = state
            .store
            .ai_subtitle_intent(user.id, now(), IntentAccess::Link { id, producer_id })
            .await?
            .ok_or_else(|| conflict("request_conflict", "The subtitle request changed"))?;
    }
    Ok(Json(operation(&state, &user, &file, &intent).await?))
}

/// `admitted`: the request already holds one of its user's places.
pub(super) async fn start_audio(
    state: &AppState,
    user: &User,
    file: &MediaFile,
    intent: &Intent,
    admitted: bool,
) -> Result<String, ApiError> {
    use crate::subtitle_translation::{config, profile, selected_file_capability};
    use crate::subtitle_translation_app::eligible_worker;
    ai_subtitles::may_start(state.store.as_ref(), user).await?;
    if let Some(receipt) = config::replay(
        state.store.as_ref(),
        user.id,
        &intent.id,
        &intent.digest,
        now(),
    )
    .await?
    {
        return operation_id(&receipt);
    }
    let language = intent.language.as_deref().unwrap_or("auto");
    let profile = if let Some(id) = &intent.speech_profile_id {
        profile::profiles()
            .into_iter()
            .find(|profile| profile.id().ok().as_ref() == Some(id))
            .ok_or_else(|| {
                conflict(
                    "profile_unavailable",
                    "The subtitle profile is no longer available",
                )
            })?
    } else {
        profile::for_task(if language == "en" {
            SpeechTask::Transcribe
        } else {
            SpeechTask::TranslateToEnglish
        })
    };
    let clock = selected_file_capability(state.store.as_ref(), file, intent.track_index)
        .await
        .map_err(|reason| conflict("source_clock_unsupported", reason))?;
    let recipe_key = plurx_core::store::subtitle_translation::recipe_key(
        &intent.source,
        &profile,
        intent.track_index,
        language,
        clock.duration_ms,
    )?;
    let rows = state
        .store
        .read_subtitle_translation(TranslationRead {
            user_id: user.id,
            now_ms: now(),
            query: TranslationQuery::RecipeOperation { recipe_key },
        })
        .await?;
    let joining = rows.first().and_then(|row| row["operation_id"].as_str());
    let existing = match joining {
        Some(id) => Some(audio_operation(state, user, id).await?),
        None => None,
    };
    // A viewer may retry any failed operation of this recipe: a hard failure
    // only after a short cooldown, which the store enforces. Without this the
    // recipe resolves to the dead operation forever and every request fails.
    let retry = existing.as_ref().filter(|row| {
        row["state"] == "stopped" || (row["state"] == "failed" && row["reason"] != "source_changed")
    });
    if !admitted {
        ai_subtitles::may_start_new(
            state.store.as_ref(),
            user,
            if retry.is_some() { None } else { joining },
        )
        .await?;
    }
    let playback_id = intent.playback_id.clone().unwrap_or_default();
    let position_ms = if playback_id.is_empty() {
        0
    } else {
        intent.position_ms.min(clock.duration_ms)
    };
    let action = if let (Some(id), Some(row)) = (joining, retry) {
        let counter = |key: &str| {
            row[key]
                .as_str()
                .and_then(|n| n.parse().ok())
                .ok_or_else(|| ApiError::Internal("Missing subtitle operation revision".into()))
        };
        TranslationAction::RetryOperation {
            operation_id: id.into(),
            expected_operation_epoch: counter("operation_epoch")?,
            expected_view_revision: counter("view_revision")?,
            expected_state: row["state"].as_str().unwrap_or_default().into(),
            playback_id,
            position_ms,
            playback_rate: 1.0,
            paused: false,
            continuity_id: None,
        }
    } else {
        let target_node_id =
            if let Some(node) = rows.first().and_then(|row| row["target_node_id"].as_str()) {
                node.to_owned()
            } else if profile.model_id == "large-v3-q5_0" {
                let spec = crate::subtitle_translation::profile::model_spec_for(&profile)?;
                let requirement =
                    crate::subtitle_translation_app::models::ensure_speech(state, &spec).await?;
                if requirement.state == "unsupported" {
                    return Err(conflict(
                        "no_capable_node",
                        "This server cannot install the selected subtitle quality",
                    ));
                }
                crate::subtitle_translation::source_worker(&state.node_id, file).await?
            } else {
                eligible_worker(state, file, &profile).await?
            };
        TranslationAction::Create {
            source: intent.source.clone(),
            profile,
            audio_index: intent.track_index,
            spoken_language: language.into(),
            duration_ms: clock.duration_ms,
            target_node_id,
            playback_id,
            position_ms,
            playback_rate: 1.0,
            paused: false,
            finish: true,
            continuity_id: None,
        }
    };
    let now_ms = now();
    let receipt = state
        .store
        .mutate_subtitle_translation(TranslationMutation {
            user_id: user.id,
            request_id: intent.id.clone(),
            request_digest: intent.digest.clone(),
            now_ms,
            intent_expires_at_ms: now_ms.saturating_add(60_000),
            action,
        })
        .await?;
    let id = operation_id(&receipt)?;
    crate::subtitle_translation_app::reconcile_after_demand(state, &id, user.id).await;
    Ok(id)
}

fn operation_id(receipt: &Value) -> Result<String, ApiError> {
    if receipt["outcome"] == "accepted" {
        return receipt["operation_id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| ApiError::Internal("Missing audio subtitle operation".into()));
    }
    if receipt["outcome"] == "retry_cooldown" {
        return Err(ApiError::typed(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "ai_subtitles_retry_later",
            "AI subtitles failed on this title a moment ago; try again in a minute",
        ));
    }
    if receipt["outcome"] == "demand_quota" {
        return Err(ApiError::typed(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "ai_subtitles_busy",
            "AI subtitle work is at capacity",
        ));
    }
    Err(conflict(
        "state_conflict",
        "The audio subtitle operation could not start",
    ))
}

async fn audio_operation(state: &AppState, user: &User, producer: &str) -> Result<Value, ApiError> {
    let mut rows = state
        .store
        .read_subtitle_translation(TranslationRead {
            user_id: user.id,
            now_ms: now(),
            query: TranslationQuery::Operation {
                operation_id: producer.into(),
            },
        })
        .await?;
    rows.pop()
        .ok_or(ApiError::NotFound("audio subtitle operation"))
}

async fn operation(
    state: &AppState,
    user: &User,
    file: &MediaFile,
    intent: &Intent,
) -> Result<Value, ApiError> {
    Ok(operation_with_text_payload(state, user, file, intent)
        .await?
        .0)
}

/// What a text translation's partial cues are read with.
struct TextProgress {
    payload: JobPayload,
    /// Known once the first slice is published.
    total_cues: Option<u64>,
}

/// The time range around a window whose cues are all translated. Text is
/// translated from the viewer's playhead, so the finished cues can start
/// anywhere: this is the unbroken run of them that reaches into the window.
/// It reaches the start of the film only from the first cue, and its end only
/// from the last; a gap between runs is never reported as ready.
fn text_coverage(
    cues: &[plurx_core::store::subtitle_text_translation::TextTranslationCue],
    total_cues: Option<u64>,
    duration_ms: i64,
    from: i64,
    to: i64,
) -> Option<(i64, i64)> {
    cues.chunk_by(|a, b| a.cue_index + 1 == b.cue_index)
        .filter_map(|run| {
            let (first, last) = (run.first()?, run.last()?);
            let start = if first.cue_index == 0 {
                0
            } else {
                first.start_ms
            };
            let end = if total_cues == Some(u64::from(last.cue_index) + 1) {
                duration_ms.max(last.end_ms)
            } else {
                last.end_ms
            };
            Some((start, end))
        })
        // A window can touch a run left behind by a seek as well as the one
        // being watched. The longer overlap is the one that serves it.
        .filter(|(start, end)| *start < to && *end > from)
        .max_by_key(|(start, end)| end.min(&to) - start.max(&from))
}

async fn operation_with_text_payload(
    state: &AppState,
    user: &User,
    file: &MediaFile,
    intent: &Intent,
) -> Result<(Value, Option<TextProgress>), ApiError> {
    let mut text_payload = None;
    let producer = || {
        intent
            .producer_id
            .as_deref()
            .ok_or(ApiError::NotFound("AI subtitle operation"))
    };
    let (status, track, duration, progress, reason, language) = match intent.route {
        IntentRoute::Download => {
            let track = if let Some(id) = &intent.stored_track_id {
                stored_track(file, id)
            } else {
                file.subtitle_streams
                    .iter()
                    .find(|track| track.index == intent.track_index)
                    .filter(|track| file.downloaded_subtitle(track.index).is_none())
                    .map(|track| track.index)
            };
            let (status, reason) = if track.is_some() {
                ("complete", Value::Null)
            } else {
                ("stopped", json!("track_deleted"))
            };
            (
                status,
                track,
                file.duration_ms.unwrap_or_default(),
                0.0,
                reason,
                None,
            )
        }
        IntentRoute::Audio => {
            let row = audio_operation(state, user, producer()?).await?;
            let track = row["asset_id"]
                .as_str()
                .and_then(|asset| stored_track(file, asset));
            let duration = row["duration_ms"].as_i64().unwrap_or(0);
            let status = match row["state"].as_str() {
                Some("complete") if track.is_some() => "complete",
                Some("failed") => "failed",
                Some("stopped" | "complete") => "stopped",
                Some("checking_source" | "waiting_model" | "waiting_capacity" | "suspended") => {
                    "queued"
                }
                _ => "working",
            };
            let progress = if duration > 0 {
                row["accepted_duration_ms"].as_i64().unwrap_or(0) as f64 / duration as f64
            } else {
                0.0
            };
            let language = row["spoken_language"]
                .as_str()
                .filter(|language| *language != "auto")
                .map(str::to_owned);
            (
                status,
                track,
                duration,
                progress,
                row["reason"].clone(),
                language,
            )
        }
        IntentRoute::Text if intent.producer_id.is_none() => {
            let (status, reason) = text_start::progress(intent);
            (
                status,
                None,
                file.duration_ms.unwrap_or_default(),
                0.0,
                json!(reason),
                None,
            )
        }
        IntentRoute::Text => {
            // Receipt and job retention differ. A missing terminal job must
            // not make the file's next subtitle choice return a 404.
            let row = match crate::subtitle_text_translation::api::job_with_payload(
                &crate::subtitle_translation_app::text_worker(state),
                producer()?,
            )
            .await?
            {
                Some((row, payload)) => {
                    text_payload = Some(TextProgress {
                        payload,
                        total_cues: row["progress"]["total"].as_u64().filter(|total| *total > 0),
                    });
                    row
                }
                None => json!({"state":"failed","reason":"job_expired"}),
            };
            let track = row["result"]["downloaded_subtitle_id"]
                .as_str()
                .and_then(|id| stored_track(file, id));
            let status = match row["state"].as_str() {
                Some("succeeded") if track.is_some() => "complete",
                Some("failed" | "succeeded") => "failed",
                Some("cancelling" | "cancelled") => "stopped",
                _ if row["progress"]["completed"].as_i64().unwrap_or(0) > 0 => "working",
                Some("queued") => "queued",
                _ => "working",
            };
            let completed = row["progress"]["completed"].as_i64().unwrap_or(0);
            let total = row["progress"]["total"].as_i64().unwrap_or(0);
            let progress = if total > 0 {
                completed as f64 / total as f64
            } else {
                0.0
            };
            (
                status,
                track,
                file.duration_ms.unwrap_or_default(),
                progress,
                row["reason"].clone(),
                None,
            )
        }
    };
    Ok((
        json!({
            "id": intent.id, "route": intent.route, "state": status,
            "ready_from_ms": if status == "complete" { Some(0) } else { None },
            "ready_to_ms": if status == "complete" { duration } else { 0 },
            "duration_ms": duration, "progress": if status == "complete" { 1.0 } else { progress.clamp(0.0, 1.0) },
            "reason":reason, "track_index":track,
            "track_id":track.and_then(|index| file.downloaded_subtitle(index)).map(|caption| caption.stable_id()),
            "spoken_language":language,
            // This node's own observation, when it produced the first cue.
            "ttfc_ms": intent.producer_id.as_deref().and_then(|producer| state.subtitle_models.translation.ttfc.latest(producer)),
        }),
        text_payload,
    ))
}

async fn resolved_intent(
    state: &AppState,
    user: &User,
    id: String,
) -> Result<(Intent, MediaFile), ApiError> {
    if uuid::Uuid::parse_str(&id).is_err() {
        return Err(ApiError::BadRequest("Invalid AI subtitle operation".into()));
    }
    let intent = state
        .store
        .ai_subtitle_intent(user.id, now(), IntentAccess::Operation { id })
        .await?
        .ok_or(ApiError::NotFound("AI subtitle operation"))?;
    let file = file(state, intent.source.file_id).await?;
    if source(&file) != intent.source {
        return Err(conflict("source_changed", "The media source changed"));
    }
    Ok((intent, file))
}

pub(crate) async fn status(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (intent, file) = resolved_intent(&state, &user, id).await?;
    text_start::resume(&state, &user, &file, &intent);
    Ok(Json(operation(&state, &user, &file, &intent).await?))
}

#[derive(Deserialize)]
pub(crate) struct CueQuery {
    from_ms: i64,
    to_ms: i64,
}

async fn published_cues(
    state: &AppState,
    user: &User,
    file: &MediaFile,
    intent: &Intent,
    index: i64,
    from: i64,
    to: i64,
) -> Result<Vec<Value>, ApiError> {
    let Some(caption) = file
        .downloaded_subtitle(index)
        .filter(|caption| caption.is_ai())
    else {
        return Ok(Vec::new());
    };
    let offset = ai_subtitles::timing::offset_for_track(state.store.as_ref(), file, index).await?;
    let original_from = (from - offset).max(0);
    let original_to = to - offset;
    if original_to <= original_from {
        return Ok(Vec::new());
    }
    let mut cues: Vec<_> = if let Some(asset) = caption
        .transcription
        .as_ref()
        .and_then(|origin| origin.progressive_asset_id.as_deref())
    {
        let producer = intent
            .producer_id
            .as_deref()
            .ok_or(ApiError::NotFound("audio subtitle operation"))?;
        let row = audio_operation(state, user, producer).await?;
        let (cues, _) = crate::http::subtitle_translation::ai_cue_window(
            state,
            user.id,
            asset,
            row["profile"]["core_ms"].as_i64().unwrap_or(0),
            original_from,
            original_to,
            None,
        )
        .await?;
        cues.into_iter()
            .map(|cue| (cue.start_ms, cue.end_ms, cue.text))
            .collect()
    } else if caption.vtt.trim() == "WEBVTT" {
        return Ok(Vec::new());
    } else {
        crate::subtitle_text_translation::text::parse(caption.vtt.as_bytes())
            .map_err(ApiError::Internal)?
            .into_iter()
            .filter(|cue| cue.start_ms < original_to && cue.end_ms > original_from)
            .map(|cue| (cue.start_ms, cue.end_ms, cue.text))
            .collect()
    };
    let visible = cues.drain(..).filter_map(|(start, end, text)| {
        let start = (start + offset).max(0);
        let end = (end + offset).min(14_400_000);
        (start < to && end > from && end > start)
            .then(|| json!({"start_ms":start,"end_ms":end,"text":text}))
    });
    // Leave space for the envelope within the native clients' response limit.
    let mut total = 0;
    Ok(visible
        .take(1024)
        .take_while(|cue| {
            total += cue.to_string().len() + 1;
            total <= 240 * 1024
        })
        .collect())
}

pub(crate) async fn cues(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(window): Query<CueQuery>,
) -> Result<Json<Value>, ApiError> {
    let (from, to) = (window.from_ms, window.to_ms);
    if from < 0 || to <= from || to > 14_400_000 || to - from > 90_000 {
        return Err(ApiError::BadRequest(
            "Choose a subtitle cue window of up to 90 seconds".into(),
        ));
    }
    let (intent, file) = resolved_intent(&state, &user, id).await?;
    text_start::resume(&state, &user, &file, &intent);
    let (summary, text_payload) =
        operation_with_text_payload(&state, &user, &file, &intent).await?;
    let (cues, coverage): (Vec<Value>, Option<(i64, i64)>) = if summary["state"] == "complete" {
        let cues = match summary["track_index"].as_i64() {
            Some(index) if intent.route != IntentRoute::Download => {
                published_cues(&state, &user, &file, &intent, index, from, to).await?
            }
            _ => Vec::new(),
        };
        (
            cues,
            Some((0, summary["duration_ms"].as_i64().unwrap_or(0))),
        )
    } else {
        let producer = || {
            intent
                .producer_id
                .as_deref()
                .ok_or(ApiError::NotFound("AI subtitle operation"))
        };
        match intent.route {
            IntentRoute::Download => (Vec::new(), None),
            IntentRoute::Audio => {
                let row = audio_operation(&state, &user, producer()?).await?;
                if let Some(asset) = row["asset_id"].as_str() {
                    let (cues, coverage) = crate::http::subtitle_translation::ai_cue_window(
                        &state,
                        user.id,
                        asset,
                        row["profile"]["core_ms"].as_i64().unwrap_or(0),
                        from,
                        to,
                        Some(producer()?),
                    )
                    .await?;
                    (cues.into_iter().map(|cue| json!({"start_ms":cue.start_ms,"end_ms":cue.end_ms,"text":cue.text})).collect(), coverage)
                } else {
                    (Vec::new(), None)
                }
            }
            IntentRoute::Text => {
                let (cues, total_cues) = match text_payload {
                    Some(text) => (
                        state.store.read_text_translation_cues(text.payload).await?,
                        text.total_cues,
                    ),
                    None => (Vec::new(), None),
                };
                let duration_ms = summary["duration_ms"].as_i64().unwrap_or(0);
                let ready = text_coverage(&cues, total_cues, duration_ms, from, to);
                // Lines read ahead of the whole track fill in until the job
                // publishes the same ones.
                let covered: Vec<_> = cues.iter().map(|cue| (cue.start_ms, cue.end_ms)).collect();
                let head = state
                    .subtitle_models
                    .translation
                    .heads
                    .uncovered(&intent.id, &covered, from, to);
                let mut visible: Vec<_> = cues
                    .into_iter()
                    .filter(|cue| cue.start_ms < to && cue.end_ms > from)
                    .map(|cue| (cue.start_ms, cue.end_ms, cue.text))
                    .chain(
                        head.into_iter()
                            .map(|cue| (cue.start_ms, cue.end_ms, cue.text)),
                    )
                    .collect();
                visible.sort();
                let visible = visible
                    .into_iter()
                    .map(|(start_ms, end_ms, text)| json!({"start_ms":start_ms,"end_ms":end_ms,"text":text}))
                    .collect();
                (visible, ready)
            }
        }
    };
    Ok(Json(
        json!({"cues":cues,"ready_from_ms":coverage.map(|(start,_)|start),
        "ready_to_ms":coverage.map_or(0, |(_,end)|end),"state":summary["state"],
        "progress":summary["progress"],"reason":summary["reason"],"track_index":summary["track_index"],
        "track_id":summary["track_id"],"spoken_language":summary["spoken_language"]}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ViewerUpdate {
    playback_id: Option<String>,
    position_ms: i64,
    playback_rate: f64,
}

#[derive(Deserialize)]
pub(crate) struct ViewerIdentity {
    playback_id: Option<String>,
}

fn playback(intent: &Intent, explicit: Option<String>) -> Result<String, ApiError> {
    let id = explicit
        .or_else(|| intent.playback_id.clone())
        .unwrap_or_else(|| intent.id.clone());
    uuid::Uuid::parse_str(&id)
        .map_err(|_| ApiError::BadRequest("Invalid playback identity".into()))?;
    Ok(id)
}

pub(crate) async fn update_viewer(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ViewerUpdate>,
) -> Result<Json<Value>, ApiError> {
    if !(0..=14_400_000).contains(&input.position_ms)
        || !input.playback_rate.is_finite()
        || input.playback_rate <= 0.0
        || input.playback_rate > 4.0
    {
        return Err(ApiError::BadRequest(
            "Invalid subtitle playhead position or rate".into(),
        ));
    }
    ai_subtitles::may_start(state.store.as_ref(), &user).await?;
    let (intent, file) = resolved_intent(&state, &user, id).await?;
    if intent.route == IntentRoute::Text {
        // The worker translates onwards from here.
        state
            .store
            .ai_subtitle_intent(
                user.id,
                now(),
                IntentAccess::MoveTextViewer {
                    id: intent.id.clone(),
                    playback_id: playback(&intent, input.playback_id)?,
                    position_ms: input.position_ms,
                },
            )
            .await?;
        text_start::resume(&state, &user, &file, &intent);
    } else if intent.route == IntentRoute::Audio {
        let playback_id = playback(&intent, input.playback_id)?;
        let operation_id = intent
            .producer_id
            .clone()
            .ok_or(ApiError::NotFound("AI subtitle operation"))?;
        let updated = state
            .store
            .ai_subtitle_viewer(plurx_core::store::ai_subtitles::Viewer {
                operation_id: operation_id.clone(),
                playback_id,
                user_id: user.id,
                now_ms: now(),
                window: Some((input.position_ms, input.playback_rate)),
            })
            .await?;
        if updated {
            crate::subtitle_translation_app::reconcile_after_demand(&state, &operation_id, user.id)
                .await;
        }
    }
    Ok(Json(operation(&state, &user, &file, &intent).await?))
}

pub(crate) async fn release_viewer(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(input): Query<ViewerIdentity>,
) -> Result<StatusCode, ApiError> {
    let (intent, _) = resolved_intent(&state, &user, id).await?;
    if intent.route == IntentRoute::Audio {
        let playback_id = playback(&intent, input.playback_id)?;
        let operation_id = intent
            .producer_id
            .clone()
            .ok_or(ApiError::NotFound("AI subtitle operation"))?;
        state
            .store
            .ai_subtitle_viewer(plurx_core::store::ai_subtitles::Viewer {
                operation_id,
                playback_id,
                user_id: user.id,
                now_ms: now(),
                window: None,
            })
            .await?;
    } else if intent.route == IntentRoute::Text {
        let playback_id = playback(&intent, input.playback_id)?;
        state
            .store
            .ai_subtitle_intent(
                user.id,
                now(),
                IntentAccess::ReleaseTextViewer {
                    id: intent.id,
                    playback_id,
                },
            )
            .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(crate) struct DeleteTrack {
    track_id: String,
}

pub(crate) async fn delete_track(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path((file_id, index)): Path<(i64, i64)>,
    Query(input): Query<DeleteTrack>,
) -> Result<StatusCode, ApiError> {
    ai_subtitles::may_start(state.store.as_ref(), &user).await?;
    let file = file(&state, file_id).await?;
    let caption = file
        .downloaded_subtitle(index)
        .filter(|caption| caption.transcription.is_some() || caption.text_translation.is_some())
        .ok_or(ApiError::NotFound("AI subtitle track"))?;
    if caption.stable_id() != input.track_id {
        return Err(conflict("track_changed", "The subtitle list changed"));
    }
    state
        .store
        .delete_ai_subtitle_track(source(&file), &input.track_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn english(target: Option<&str>) -> Result<(), ApiError> {
    if target.is_none_or(|target| target == "en") {
        Ok(())
    } else {
        Err(ApiError::BadRequest("Choose English subtitles".into()))
    }
}

async fn file(state: &AppState, id: i64) -> Result<MediaFile, ApiError> {
    state
        .store
        .get_file(id)
        .await?
        .ok_or(ApiError::NotFound("file"))
}

fn block(code: &str, message: &str) -> Value {
    json!({ "code": code, "message": message })
}

// Read quota for the selected route only. A cached input is sufficient to
// identify an existing text producer; opening the menu must never start extraction.
async fn quota_blocks(
    state: &AppState,
    user: &User,
    file: &MediaFile,
    selected: &selection::Source<'_>,
    quality: settings::Quality,
) -> Result<bool, ApiError> {
    let now = now();
    if user.is_admin
        || state
            .store
            .ai_subtitle_active_work(user.id, None, now)
            .await?
            < ai_subtitles::MAX_ACTIVE_PER_USER
    {
        return Ok(false);
    }
    let count = match selected {
        selection::Source::Text(track, language) => {
            let Some(bytes) = crate::subtitles::read_cached_vtt_with_store(
                &state.subs_dir,
                file,
                track.index,
                &state.subtitle_source_access(),
            )
            .await
            .ok()
            .flatten() else {
                return Ok(true);
            };
            let payload = crate::subtitle_text_translation::api::translation_payload(
                &crate::subtitle_translation_app::text_worker(state),
                file,
                track.index,
                language.clone(),
                hex::encode(Sha256::digest(bytes)),
                user.id,
            )
            .await?;
            state
                .store
                .ai_subtitle_active_work(user.id, Some(JoiningWork::Text(&payload)), now)
                .await?
        }
        selection::Source::Audio(track, _) => {
            let Ok(clock) = crate::subtitle_translation::selected_file_capability(
                state.store.as_ref(),
                file,
                track.index,
            )
            .await
            else {
                return Ok(true);
            };
            let profile = crate::subtitle_translation::profile::for_quality(
                SpeechTask::TranslateToEnglish,
                quality,
            );
            let recipe_key = plurx_core::store::subtitle_translation::recipe_key(
                &source(file),
                &profile,
                track.index,
                "auto",
                clock.duration_ms,
            )?;
            let rows = state
                .store
                .read_subtitle_translation(TranslationRead {
                    user_id: user.id,
                    now_ms: now,
                    query: TranslationQuery::RecipeOperation { recipe_key },
                })
                .await?;
            let Some(id) = rows.first().and_then(|row| row["operation_id"].as_str()) else {
                return Ok(true);
            };
            state
                .store
                .ai_subtitle_active_work(user.id, Some(JoiningWork::Audio(id)), now)
                .await?
        }
    };
    Ok(count >= ai_subtitles::MAX_ACTIVE_PER_USER)
}

pub(crate) async fn describe(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(file_id): Path<i64>,
    Query(input): Query<Options>,
) -> Result<Json<Value>, ApiError> {
    let target = input.target.as_deref().unwrap_or("en");
    if !crate::online_subtitles::valid_language(target) {
        return Err(ApiError::BadRequest("Choose a subtitle language".into()));
    }
    let file = file(&state, file_id).await?;
    let preferred = crate::subtitle_transcription::normalized_language(target);
    if preferred != "en" {
        let existing = file
            .subtitle_streams
            .iter()
            .find(|track| {
                !track.forced && plurx_core::tracks::lang_matches(&track.language, target)
            })
            .map(|track| track.index);
        return Ok(Json(json!({
            "target":preferred, "allowed":false, "existing_index":existing,
            "blocked":null, "route":null, "label":null, "estimate":null,
            "source":null, "alternatives":[], "operation":null,
            "search_online":crate::subtitle_downloads::configured(&state).await?,
        })));
    }
    let current = settings::read_store(state.store.as_ref()).await?.settings;
    let may_start = user.is_admin || current.who == settings::Who::Everyone;
    let existing = selection::existing_english(&file);
    let candidates = selection::candidates(&file, selection::Route::Auto, input.audio_index);
    let text_ready = async {
        if !current.translate_text
            || !candidates
                .iter()
                .any(|source| source.route() == selection::Route::Text)
        {
            return Ok::<bool, ApiError>(false);
        }
        Ok(crate::subtitle_text_translation::workers(
            &crate::subtitle_translation_app::text_worker(&state),
        )
        .await?
        .iter()
        .any(|worker| worker["status"] == "verified"))
    };
    let audio_ready = async {
        if !current.from_audio
            || !candidates
                .iter()
                .any(|source| source.route() == selection::Route::Audio)
        {
            return Ok::<bool, ApiError>(false);
        }
        let profile_id = crate::subtitle_translation::profile::for_quality(
            SpeechTask::TranslateToEnglish,
            audio_quality(current.quality, true),
        )
        .id()?;
        Ok(crate::subtitle_translation_app::workers_public(&state)
            .await?
            .iter()
            .any(|worker| {
                worker["eligible"] == true
                    && worker["capabilities"]
                        .as_array()
                        .is_some_and(|capabilities| {
                            capabilities.iter().any(|capability| {
                                capability["profile_id"] == profile_id
                                    && capability["status"] == "verified"
                            })
                        })
            }))
    };
    let (text_ready, audio_ready) = if may_start && existing.is_none() {
        tokio::try_join!(text_ready, audio_ready)?
    } else {
        (false, false)
    };
    let online = crate::subtitle_downloads::configured(&state).await?;
    let auto_download = may_start && existing.is_none() && current.download_match && online;
    let selected = candidates.iter().find(|source| match source {
        selection::Source::Text(..) => text_ready,
        selection::Source::Audio(..) => audio_ready,
    });
    let blocked = if existing.is_some() {
        Value::Null
    } else if !may_start {
        block(
            "admins_only",
            "An administrator has limited AI subtitles to admins",
        )
    } else if auto_download && selected.is_none() {
        Value::Null
    } else if !current.from_audio && !current.translate_text {
        block("disabled", "AI subtitle creation is off")
    } else if candidates.is_empty() {
        block(
            "no_audio",
            "This title has no compatible audio or subtitle track",
        )
    } else if let Some(selected) = selected {
        if quota_blocks(
            &state,
            &user,
            &file,
            selected,
            audio_quality(current.quality, true),
        )
        .await?
        {
            block("quota", "You already have two AI subtitle jobs in progress")
        } else {
            Value::Null
        }
    } else {
        block(
            "no_capable_node",
            "No worker is ready to create these subtitles",
        )
    };
    // An exact online match can satisfy Auto without creating another AI job.
    let (blocked, selected) = if auto_download && blocked["code"] == "quota" {
        (Value::Null, None)
    } else {
        (blocked, selected)
    };
    let source_descriptor = selected.map(|source| match source {
        selection::Source::Text(track, language) => {
            json!({"kind":"subtitle","index":track.index,"language":language,"detected":false})
        }
        selection::Source::Audio(track, language) => {
            json!({"kind":"audio","index":track.index,"language":language,"detected":false})
        }
    });
    let alternatives = if selected.is_some() && text_ready && audio_ready {
        vec![json!({"route":"audio","label":"Use the audio instead"})]
    } else {
        Vec::new()
    };
    let estimate = selected.map(|source| match source {
        selection::Source::Text(..) => "about a minute",
        selection::Source::Audio(..) => "starts in a few seconds",
    });
    let progress = match state
        .store
        .ai_subtitle_intent(
            user.id,
            now(),
            IntentAccess::Latest {
                source: source(&file),
            },
        )
        .await?
    {
        Some(intent) => Some(operation(&state, &user, &file, &intent).await?),
        None => None,
    };
    Ok(Json(json!({
        "target":"en",
        "allowed":may_start && blocked.is_null(),
        "blocked":blocked,
        "existing_index":existing,
        "route": if auto_download && selected.is_none() { json!("download") } else { json!(selected.map(selection::Source::route)) },
        "label": selected.map(selection::Source::label).or_else(|| auto_download.then(|| "Download a match".to_owned())),
        "search_online": online,
        "estimate":estimate,
        "source":source_descriptor,
        "alternatives":alternatives,
        "operation":progress,
    })))
}

#[cfg(test)]
mod text_coverage_tests {
    use super::text_coverage;
    use plurx_core::store::subtitle_text_translation::TextTranslationCue;

    /// Ten-second cues with ten-second pauses: cue 3 runs from 1:00 to 1:10.
    fn cues(indexes: &[u32]) -> Vec<TextTranslationCue> {
        indexes
            .iter()
            .map(|index| TextTranslationCue {
                cue_index: *index,
                input_sha256: String::new(),
                id: index.to_string(),
                start_ms: i64::from(*index) * 20_000,
                end_ms: i64::from(*index) * 20_000 + 10_000,
                text: "Text".into(),
            })
            .collect()
    }

    #[test]
    fn translated_text_is_ready_only_in_the_unbroken_run_around_the_window() {
        let film = 1_000_000;
        // Translated around 10:00, with nothing before it.
        let ahead = cues(&[30, 31, 32]);
        assert_eq!(
            text_coverage(&ahead, Some(50), film, 590_000, 635_000),
            Some((600_000, 650_000))
        );
        assert_eq!(text_coverage(&ahead, Some(50), film, 0, 45_000), None);
        // Two runs: each window sees its own, never the gap between them.
        let two = cues(&[0, 1, 30, 31]);
        assert_eq!(
            text_coverage(&two, Some(50), film, 0, 45_000),
            Some((0, 30_000))
        );
        assert_eq!(
            text_coverage(&two, Some(50), film, 600_000, 645_000),
            Some((600_000, 630_000))
        );
        assert_eq!(text_coverage(&two, Some(50), film, 100_000, 145_000), None);
        // A window that also touches the run behind it reports the one watched.
        let near = cues(&[0, 1, 2, 4, 5, 6]);
        assert_eq!(
            text_coverage(&near, Some(50), film, 45_000, 115_000),
            Some((80_000, 130_000))
        );
        // A pause between two finished cues is ready.
        assert_eq!(
            text_coverage(&ahead, Some(50), film, 611_000, 619_000),
            Some((600_000, 650_000))
        );
        // The last cue reaches the end of the film, once the count is known.
        let tail = cues(&[48, 49]);
        assert_eq!(
            text_coverage(&tail, Some(50), film, 992_000, 999_000),
            Some((960_000, film))
        );
        assert_eq!(text_coverage(&tail, None, film, 992_000, 999_000), None);
        assert_eq!(text_coverage(&[], None, film, 0, 45_000), None);
    }
}
