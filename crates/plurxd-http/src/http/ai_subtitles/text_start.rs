//! Starting a text translation whose source track is not extracted yet.
//!
//! Extracting an embedded track reads the whole film and can take a minute, so
//! a start answers at once and the node that received it extracts afterwards.
//! The durable receipt is the request: until it names a producer the operation
//! is `queued` with `preparing_source`, and any later read of it resumes the
//! work on whichever node answers, so a restart loses only the time spent.
//! Submitting the job is idempotent under the receipt's own ID, which makes two
//! nodes preparing the same request harmless.
use crate::{
    ai_subtitles::{self, MAX_ACTIVE_PER_USER},
    http::error::ApiError,
    state::AppState,
};
use axum::http::StatusCode;
use plurx_core::{
    domain::{MediaFile, User},
    store::ai_subtitles::{Intent, IntentAccess, IntentRoute, TEXT_PREPARATION_MS},
};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, MutexGuard},
    time::Duration,
};

/// One request this process is preparing, or could not.
struct Preparation {
    user_id: i64,
    issued_at_ms: i64,
    failed: Option<&'static str>,
}

static PREPARATIONS: LazyLock<Mutex<HashMap<String, Preparation>>> = LazyLock::new(Mutex::default);

fn preparations() -> MutexGuard<'static, HashMap<String, Preparation>> {
    PREPARATIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn expired(issued_at_ms: i64) -> bool {
    crate::clock::clock_ms().saturating_sub(issued_at_ms) >= TEXT_PREPARATION_MS
}

/// Refuse a start that would exceed this user's active work. Preparations here
/// are counted too: they have no job for the store to count yet.
pub(super) async fn admit(state: &AppState, user: &User) -> Result<(), ApiError> {
    ai_subtitles::may_start_new(state.store.as_ref(), user, None).await?;
    let preparing = preparations()
        .values()
        .filter(|entry| entry.user_id == user.id && entry.failed.is_none())
        .count();
    if !user.is_admin && preparing as i64 >= MAX_ACTIVE_PER_USER {
        return Err(ApiError::typed(
            StatusCode::TOO_MANY_REQUESTS,
            "ai_subtitles_busy",
            "You already have two AI subtitle jobs in progress",
        ));
    }
    Ok(())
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

/// Extract the source track and submit the job in the background. A request
/// already being prepared here, or that failed here, is left as it is.
pub(super) fn prepare(state: &AppState, user: &User, file: &MediaFile, intent: &Intent) {
    {
        let mut entries = preparations();
        entries.retain(|_, entry| entry.failed.is_none() || !expired(entry.issued_at_ms));
        if entries.contains_key(&intent.id) {
            return;
        }
        entries.insert(
            intent.id.clone(),
            Preparation {
                user_id: user.id,
                issued_at_ms: intent.issued_at_ms,
                failed: None,
            },
        );
    }
    let (state, user, file, intent) = (state.clone(), user.clone(), file.clone(), intent.clone());
    tokio::spawn(async move {
        // A task that dies leaves no entry, so the next read resumes it.
        let entry = Entry(intent.id.clone());
        loop {
            match link(&state, &user, &file, &intent).await {
                Ok(_) => return,
                // The track is fine, but no CPU thread came free to read it.
                Err(ApiError::TypedRetry {
                    code: "subtitle_pending",
                    retry_after_seconds,
                    ..
                }) if !expired(intent.issued_at_ms) => {
                    tokio::time::sleep(Duration::from_secs(retry_after_seconds)).await;
                }
                Err(error) => {
                    let code = error.code().unwrap_or("subtitle_unavailable");
                    tracing::warn!(
                        target: "plurxd::ai_subtitles::text_start",
                        file_id = file.id,
                        operation_id = %intent.id,
                        code,
                        "AI subtitle source could not be prepared"
                    );
                    entry.fail(code);
                    return;
                }
            }
        }
    });
}

struct Entry(String);

impl Entry {
    fn fail(self, code: &'static str) {
        if let Some(entry) = preparations().get_mut(&self.0) {
            entry.failed = Some(code);
        }
        std::mem::forget(self);
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        preparations().remove(&self.0);
    }
}

/// Continue a request that still has no producer, for example after the node
/// that received it restarted.
pub(super) fn resume(state: &AppState, user: &User, file: &MediaFile, intent: &Intent) {
    if intent.route == IntentRoute::Text
        && intent.producer_id.is_none()
        && !expired(intent.issued_at_ms)
    {
        prepare(state, user, file, intent);
    }
}

/// The state and reason of a text request that has no producer yet.
pub(super) fn progress(intent: &Intent) -> (&'static str, &'static str) {
    match preparations().get(&intent.id) {
        Some(Preparation {
            failed: Some(code), ..
        }) => ("failed", code),
        Some(_) => ("queued", "preparing_source"),
        None if expired(intent.issued_at_ms) => ("failed", "job_expired"),
        None => ("queued", "preparing_source"),
    }
}
