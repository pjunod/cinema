//! `GET /api/v1/files/{id}/audio-window`: a bounded window of one soundtrack
//! as 16 kHz mono PCM WAV, for captions recognized on the viewer's own device
//! (`docs/features/DEVICE-CAPTIONS.md`).
//!
//! It is a read of the file beside playback, not part of it: no session, no
//! producer demand, nothing cached or stored, and captions never come back.

use super::error::ApiError;
use super::extract::AuthUser;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};
use plurx_core::process::bounded::{cancellable, with_original_work_keeper};
use plurxd_admission::admission::TranscodePermit;
use plurxd_admission::request_helpers::HelperPermitKeeper;
use plurxd_media_core::audio_window::{self, AudioWindow, DEFAULT_WINDOW_MS, MAX_WINDOW_MS};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;
use tokio::sync::OwnedMutexGuard;
use tokio_util::sync::CancellationToken;

/// How long a request waits for its one CPU thread before answering busy.
const CPU_ADMISSION_WAIT: Duration = Duration::from_secs(10);
const BUSY_RETRY_SECS: u64 = 5;

/// One decode at a time for each viewer and file, so one viewer's repeated
/// requests cannot take more than one thread of the node.
type Flight = Arc<tokio::sync::Mutex<()>>;
type Flights = HashMap<(i64, i64), Weak<tokio::sync::Mutex<()>>>;
static FLIGHTS: LazyLock<Mutex<Flights>> = LazyLock::new(Default::default);

fn flight(user_id: i64, file_id: i64) -> Flight {
    let mut flights = FLIGHTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    flights.retain(|_, held| held.strong_count() > 0);
    if let Some(held) = flights.get(&(user_id, file_id)).and_then(Weak::upgrade) {
        return held;
    }
    let made = Flight::default();
    flights.insert((user_id, file_id), Arc::downgrade(&made));
    made
}

fn busy() -> ApiError {
    ApiError::TypedRetry {
        status: axum::http::StatusCode::SERVICE_UNAVAILABLE,
        code: "audio_window_busy",
        message: "the server is busy; try again shortly".into(),
        retry_after_seconds: BUSY_RETRY_SECS,
    }
}

/// Decode in a task that keeps the thread and the viewer's flight until the
/// child is reaped. Dropping the returned future (the client went away) has
/// the child killed and waited for, not abandoned.
async fn decode_for_viewer(
    decoder: String,
    source: impl std::ops::Deref<Target = std::fs::File> + Send + Sync + 'static,
    path: std::path::PathBuf,
    window: AudioWindow,
    cpu: TranscodePermit,
    turn: OwnedMutexGuard<()>,
) -> Result<Result<Vec<u8>, String>, tokio::task::JoinError> {
    let cancellation = CancellationToken::new();
    let _demand = cancellation.clone().drop_guard();
    let keeper = HelperPermitKeeper::new(cpu);
    tokio::spawn(cancellable(
        cancellation,
        with_original_work_keeper(keeper, async move {
            let _turn = turn;
            audio_window::decode(&decoder, &source, &path, window).await
        }),
    ))
    .await
}

#[derive(Deserialize)]
pub struct WindowQuery {
    /// The soundtrack the viewer is hearing (`audio` ordinal from the
    /// decision). Required: the server never guesses which one that is.
    audio: i64,
    from_ms: i64,
    duration_ms: Option<i64>,
}

fn requested(
    query: &WindowQuery,
    file: &plurx_core::domain::MediaFile,
) -> Result<AudioWindow, ApiError> {
    if !file
        .audio_streams
        .iter()
        .any(|audio| audio.index == query.audio)
    {
        return Err(ApiError::BadRequest("unknown audio track".into()));
    }
    let asked = query.duration_ms.unwrap_or(DEFAULT_WINDOW_MS);
    if !(1..=MAX_WINDOW_MS).contains(&asked) {
        return Err(ApiError::BadRequest(format!(
            "duration_ms must be between 1 and {MAX_WINDOW_MS}"
        )));
    }
    // A file with no probed length is still bounded: one day of film.
    let end = file.duration_ms.unwrap_or(86_400_000);
    if query.from_ms < 0 || query.from_ms >= end {
        return Err(ApiError::BadRequest("from_ms is outside the file".into()));
    }
    Ok(AudioWindow {
        audio_index: query.audio,
        from_ms: query.from_ms,
        duration_ms: asked.min(end - query.from_ms),
    })
}

pub async fn window(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<WindowQuery>,
) -> Result<Response, ApiError> {
    let file = super::stream::load_file(&state, id).await?;
    let window = requested(&query, &file)?;
    let source = crate::fragment_index_cluster::open_source_fence(&file, None)
        .await
        .map_err(|_| ApiError::NotFound("file on disk"))?;
    let turn = tokio::time::timeout(CPU_ADMISSION_WAIT, flight(user.id, id).lock_owned())
        .await
        .map_err(|_| busy())?;
    // Foreground, as for a subtitle track somebody asked for: the viewer
    // turned captions on and sees none until this answers. The companion class
    // that browsing helpers use is refused whenever the software budget is
    // full, which is exactly while this viewer's own software transcode runs,
    // so captions would never arrive there.
    let Some(cpu) = plurxd_admission::request_helpers::admit_foreground_helper(
        &state.transcode.admissions(),
        state.transcode.software_budget().await,
        tokio::time::Instant::now() + CPU_ADMISSION_WAIT,
    )
    .await
    else {
        return Err(busy());
    };
    let decoding = decode_for_viewer(
        crate::ffmpeg::ffmpeg_bin(),
        source.handle,
        file.path,
        window,
        cpu,
        turn,
    );
    let document = decoding
        .await
        .map_err(|_| ApiError::ServiceUnavailable("audio window decode stopped".into()))?
        .map_err(|error| {
            tracing::warn!(file_id = id, %error, "audio window could not be decoded");
            ApiError::Typed {
                status: axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                code: "audio_window_undecodable",
                message: "this soundtrack could not be decoded".into(),
            }
        })?;
    let mut response = document.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/wav"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    Ok(response)
}

#[cfg(test)]
#[path = "audio_window_tests.rs"]
mod tests;
