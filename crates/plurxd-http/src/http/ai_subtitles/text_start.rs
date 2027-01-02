//! Starting a text translation whose source track is not extracted yet.
//!
//! Extracting an embedded track reads the whole film and can take a minute, so
//! a start answers at once and the node that received it extracts afterwards.
//! The durable receipt is the request: until it names a producer the operation
//! is `queued` with `preparing_source`. The node doing the work holds a short
//! claim on the receipt; once it lapses, the next read resumes the work on the
//! node that answers, so a restart loses only the time spent. The outcome is
//! recorded on the receipt too. Submitting is idempotent under the receipt's
//! own ID, so an overlap of two nodes is harmless.
use crate::{http::error::ApiError, state::AppState};
use axum::http::StatusCode;
use plurx_core::{
    domain::{MediaFile, User},
    store::ai_subtitles::{Intent, IntentAccess, IntentRoute, TEXT_PREPARATION_MS},
};
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicBool, Ordering},
        LazyLock, Mutex, MutexGuard,
    },
    time::Duration,
};

/// How long a preparation's claim holds without renewal, and how often it is
/// renewed. A node that dies hands its requests on after the first.
const CLAIM_MS: i64 = 30_000;
const RENEW: Duration = Duration::from_secs(10);

/// The requests this process has a task for, so that one viewer's polls do
/// not start one each.
static TASKS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

fn tasks() -> MutexGuard<'static, HashSet<String>> {
    TASKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Submit the translation job for this receipt and record it there.
pub(crate) async fn link(
    state: &AppState,
    user: &User,
    file: &MediaFile,
    intent: &Intent,
) -> Result<Intent, ApiError> {
    use crate::subtitle_text_translation::api;
    let language = intent
        .language
        .clone()
        .ok_or_else(|| ApiError::Internal("Missing subtitle language".into()))?;
    let response = api::create(
        &crate::subtitle_translation_app::text_worker(state),
        user,
        file.id,
        intent.track_index,
        api::CreateRequest::ai_start(
            intent.id.clone(),
            file,
            language,
            intent.text_input_sha256.clone(),
        ),
    )
    .await?;
    let producer_id = response["job_id"]
        .as_str()
        .ok_or_else(|| ApiError::Internal("Missing text translation job".into()))?
        .to_owned();
    let access = |access| {
        state
            .store
            .ai_subtitle_intent(user.id, crate::clock::clock_ms(), access)
    };
    let linked = access(IntentAccess::Link {
        id: intent.id.clone(),
        producer_id,
    })
    .await?
    .ok_or_else(|| {
        ApiError::typed(
            StatusCode::CONFLICT,
            "request_conflict",
            "The subtitle request changed",
        )
    })?;
    if linked.viewer_released {
        // The viewer left during the extraction. As after any release, the
        // work finishes in the background without holding their slot.
        access(IntentAccess::ReleaseTextViewer {
            id: linked.id.clone(),
            playback_id: linked
                .playback_id
                .clone()
                .unwrap_or_else(|| linked.id.clone()),
        })
        .await?;
    }
    Ok(linked)
}

/// Continue a request that has no producer and that no node is preparing:
/// a new one, or one whose node went away.
pub(super) fn resume(state: &AppState, user: &User, file: &MediaFile, intent: &Intent) {
    if !intent.needs_text_preparation(crate::clock::clock_ms())
        || !tasks().insert(intent.id.clone())
    {
        return;
    }
    let task = Task(intent.id.clone());
    let (state, user, file, intent) = (state.clone(), user.clone(), file.clone(), intent.clone());
    let work = async move {
        let _task = task;
        if let Err(error) = prepare(&state, &user, &file, &intent).await {
            tracing::warn!(
                target: "plurxd::ai_subtitles::text_start",
                file_id = file.id,
                operation_id = %intent.id,
                ?error,
                "AI subtitle preparation was interrupted"
            );
        }
    };
    #[cfg(test)]
    let work = {
        use crate::subtitle_text_translation::TEST_WORKER_OBSERVATIONS;
        let observed = TEST_WORKER_OBSERVATIONS
            .try_with(Clone::clone)
            .unwrap_or_default();
        let speech = crate::subtitle_translation::TEST_WORKER_OBSERVATIONS
            .try_with(Clone::clone)
            .unwrap_or_default();
        TEST_WORKER_OBSERVATIONS.scope(
            observed,
            crate::subtitle_translation::TEST_WORKER_OBSERVATIONS.scope(speech, work),
        )
    };
    tokio::spawn(work);
}

struct Task(String);

impl Drop for Task {
    fn drop(&mut self) {
        tasks().remove(&self.0);
    }
}

/// Extract the source track and submit the job while holding the receipt's
/// claim. A node that cannot translate leaves the request for one that can.
async fn prepare(
    state: &AppState,
    user: &User,
    file: &MediaFile,
    intent: &Intent,
) -> Result<(), ApiError> {
    if !crate::subtitle_text_translation::workers(&crate::subtitle_translation_app::text_worker(
        state,
    ))
    .await?
    .iter()
    .any(|worker| worker["status"] == "verified")
    {
        return Ok(());
    }
    let owner = uuid::Uuid::new_v4().to_string();
    let claim = || {
        let now_ms = crate::clock::clock_ms();
        state.store.ai_subtitle_intent(
            user.id,
            now_ms,
            IntentAccess::PrepareText {
                id: intent.id.clone(),
                owner: owner.clone(),
                until_ms: now_ms.saturating_add(CLAIM_MS),
            },
        )
    };
    let held = claim().await?.is_some_and(|receipt| {
        receipt.producer_id.is_none()
            && receipt.preparation_failed.is_none()
            && receipt
                .preparation
                .is_some_and(|preparation| preparation.owner == owner)
    });
    if !held {
        return Ok(());
    }
    let no_head = AtomicBool::new(false);
    let work = submit(state, user, file, intent, &no_head);
    tokio::pin!(work);
    // Until the track is read, the lines around the viewer come from here.
    let worker = crate::subtitle_translation_app::text_worker(state);
    let head = crate::subtitle_text_translation::head::fill(
        &worker,
        file,
        intent.track_index,
        &intent.id,
        || watched_position(state, user, intent),
    );
    tokio::pin!(head);
    let mut head_running = true;
    let mut renew_at = tokio::time::Instant::now() + RENEW;
    let error = loop {
        tokio::select! {
            result = &mut work => match result {
                Ok(_) => return Ok(()),
                Err(error) => break error,
            },
            gave_up = &mut head, if head_running => {
                head_running = false;
                no_head.store(gave_up, Ordering::Relaxed);
            },
            () = tokio::time::sleep_until(renew_at) => {
                renew_at = tokio::time::Instant::now() + RENEW;
                // A missed renewal is harmless: submitting is idempotent.
                if let Err(error) = claim().await {
                    tracing::debug!(%error, "renewing an AI subtitle preparation");
                }
            }
        }
    };
    tracing::warn!(
        target: "plurxd::ai_subtitles::text_start",
        file_id = file.id,
        operation_id = %intent.id,
        code = reason(&error),
        "AI subtitle source could not be prepared"
    );
    if !fall_back(state, user, file, intent, &error).await? {
        fail(state, user, intent, &error).await?;
    }
    Ok(())
}

/// Where the viewer of this request is now, unless they left.
async fn watched_position(
    state: &AppState,
    user: &User,
    intent: &Intent,
) -> Result<Option<i64>, String> {
    Ok(state
        .store
        .ai_subtitle_intent(
            user.id,
            crate::clock::clock_ms(),
            IntentAccess::Operation {
                id: intent.id.clone(),
            },
        )
        .await
        .map_err(|error| error.to_string())?
        .filter(|latest| !latest.viewer_released)
        .map(|latest| latest.position_ms))
}

/// [`link`], waiting out a busy extractor and brief store trouble. With no
/// lines to show meanwhile (`no_head`), a request that may use the audio
/// instead does not wait for the extractor.
async fn submit(
    state: &AppState,
    user: &User,
    file: &MediaFile,
    intent: &Intent,
    no_head: &AtomicBool,
) -> Result<Intent, ApiError> {
    let mut interruptions = 0;
    loop {
        let wait = match link(state, user, file, intent).await {
            // The track is fine, but no CPU thread or disk reader came free.
            Err(ApiError::TypedRetry {
                code: "subtitle_pending",
                retry_after_seconds,
                ..
            }) if !expired(intent.issued_at_ms)
                && !(no_head.load(Ordering::Relaxed) && intent.audio_fallback.is_some()) =>
            {
                Duration::from_secs(retry_after_seconds)
            }
            Err(error) if error.code().is_none() && interruptions < 3 => {
                interruptions += 1;
                Duration::from_secs(2)
            }
            settled => return settled,
        };
        tokio::time::sleep(wait).await;
    }
}

/// An `auto` request asked for subtitles, not for this track: use the audio
/// it named instead. Returns whether the receipt now has that producer.
async fn fall_back(
    state: &AppState,
    user: &User,
    file: &MediaFile,
    intent: &Intent,
    error: &ApiError,
) -> Result<bool, ApiError> {
    // These refuse the request itself, whatever its source.
    if matches!(
        error.code(),
        Some("ai_subtitles_busy" | "quota_exceeded" | "request_conflict" | "source_changed")
    ) {
        return Ok(false);
    }
    // Read again: the viewer may have moved or left during the extraction.
    let Some(mut audio) = state
        .store
        .ai_subtitle_intent(
            user.id,
            crate::clock::clock_ms(),
            IntentAccess::Operation {
                id: intent.id.clone(),
            },
        )
        .await?
        .filter(|latest| latest.producer_id.is_none() && !latest.viewer_released)
    else {
        return Ok(false);
    };
    let Some(fallback) = audio.audio_fallback.clone() else {
        return Ok(false);
    };
    audio.route = IntentRoute::Audio;
    audio.track_index = fallback.track_index;
    audio.speech_profile_id = Some(fallback.speech_profile_id);
    audio.language = None;
    let producer_id = match super::routes::start_audio(state, user, file, &audio, true).await {
        Ok(producer_id) => producer_id,
        Err(error) => {
            tracing::info!(
                target: "plurxd::ai_subtitles::text_start",
                file_id = file.id,
                code = reason(&error),
                "AI subtitles could not fall back to the audio"
            );
            return Ok(false);
        }
    };
    Ok(state
        .store
        .ai_subtitle_intent(
            user.id,
            crate::clock::clock_ms(),
            IntentAccess::FallBackToAudio {
                id: intent.id.clone(),
                producer_id,
            },
        )
        .await?
        .is_some())
}

fn reason(error: &ApiError) -> &'static str {
    error.code().unwrap_or("subtitle_unavailable")
}

/// Settle the receipt as failed, on every node, so that no later read starts
/// what this one could not.
pub(super) async fn fail(
    state: &AppState,
    user: &User,
    intent: &Intent,
    error: &ApiError,
) -> Result<(), ApiError> {
    state
        .store
        .ai_subtitle_intent(
            user.id,
            crate::clock::clock_ms(),
            IntentAccess::FailText {
                id: intent.id.clone(),
                code: reason(error).to_owned(),
            },
        )
        .await?;
    Ok(())
}

/// The state and reason of a text request that has no producer yet.
pub(super) fn progress(intent: &Intent) -> (&'static str, &str) {
    match &intent.preparation_failed {
        Some(code) => ("failed", code),
        None if expired(intent.issued_at_ms) => ("failed", "job_expired"),
        None => ("queued", "preparing_source"),
    }
}

fn expired(issued_at_ms: i64) -> bool {
    crate::clock::clock_ms().saturating_sub(issued_at_ms) >= TEXT_PREPARATION_MS
}
