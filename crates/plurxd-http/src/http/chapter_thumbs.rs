//! Chapter thumbnails: one small frame per chapter, made on request and kept
//! under the node-local runtime cache.
//!
//! The watch view shows a picture for every chapter. Nothing on the server
//! held such a picture, so this route makes one the first time it is asked
//! for: a single `ffmpeg` seek into the source, one decoded frame scaled to
//! 320 px wide, written as JPEG beside the other node-local caches. The second
//! request for the same chapter is a file read. There is no background
//! producer and no library sweep — the only work this module ever does is the
//! chapter a viewer's page just asked for, and every extraction is counted so
//! Settings → Playback → Chapter thumbnails can say how many ran, how many
//! failed and how many are running now. The `chapter_thumbnails` switch there
//! stops new extractions; nothing here outlives the request that started it
//! by more than the extraction timeout. A failed extraction leaves a marker so the next page
//! view of a broken file does not run ffmpeg again for an hour. The cache has
//! shares the playback disk budget: idle thumbnails and failed attempts evict
//! with other playback caches, while active extraction and response bodies
//! retain their namespace pins.

use std::path::{Path as FsPath, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use tokio::sync::Semaphore;

use super::dto::{chapters_from_probe_json, ChapterDto};
use super::error::ApiError;
use super::extract::AuthUser;
pub(crate) use crate::playback_cache::chapter_thumbs::cache_root;
use crate::state::AppState;

/// Seek past the chapter mark so a fade-from-black chapter start still yields
/// a picture, but never past the chapter's midpoint.
const SEEK_OFFSET_MS: i64 = 2_000;
/// Two extractions at a time on a node. A watch page asks for every chapter of
/// the title at once; the rest queue for a permit rather than fanning out one
/// ffmpeg per chapter.
pub(crate) const EXTRACT_CONCURRENCY: usize = 2;
/// How long a request waits for a permit before it is told to come back. The
/// page loads thumbnails two at a time and retries a refusal once, so a
/// viewer rarely sees this; it bounds what several viewers can pile up.
const PERMIT_WAIT: Duration = Duration::from_secs(10);
/// How long a request that holds a fan-out slot waits for the node's CPU.
/// Short: the usual blocker is maintenance holding the whole budget, which
/// does not clear within a page view.
const CPU_ADMISSION_WAIT: Duration = Duration::from_secs(1);
const BUSY_RETRY_AFTER_SECS: &str = "5";
/// One seek plus one decoded frame. A remux on a slow disk still finishes in a
/// few seconds; anything longer is a stuck child and is killed.
pub(crate) const EXTRACT_TIMEOUT: Duration = Duration::from_secs(15);
/// A chapter whose extraction failed is not retried on every page view: the
/// failure is remembered beside the thumbnails for this long, and the route
/// answers 404 from the marker without spawning ffmpeg again.
const FAILURE_TTL: Duration = Duration::from_secs(60 * 60);
/// A 320-px JPEG is tens of kilobytes. Bound the pipe so a misbehaving encoder
/// cannot fill the cache.
const MAX_THUMB_BYTES: u64 = 2 * 1024 * 1024;
const CACHE_CONTROL: &str = "private, max-age=604800";

static EXTRACT_PERMITS: Semaphore = Semaphore::const_new(EXTRACT_CONCURRENCY);

/// Process-local counts for the Playback settings card: requests answered from the
/// cache, extractions that produced a thumbnail, extractions that failed, and
/// extractions running right now.
static SERVED_CACHED: AtomicU64 = AtomicU64::new(0);
static GENERATED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static IN_FLIGHT: AtomicU64 = AtomicU64::new(0);
static REFUSED_OFF: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub served_cached: u64,
    pub generated: u64,
    pub failed: u64,
    pub in_flight: u64,
    pub refused_off: u64,
}

pub(crate) fn snapshot() -> Snapshot {
    Snapshot {
        served_cached: SERVED_CACHED.load(Ordering::Relaxed),
        generated: GENERATED.load(Ordering::Relaxed),
        failed: FAILED.load(Ordering::Relaxed),
        in_flight: IN_FLIGHT.load(Ordering::Relaxed),
        refused_off: REFUSED_OFF.load(Ordering::Relaxed),
    }
}

/// What the cache holds on disk right now: thumbnail count and bytes. Bounded
/// by the number of chapters ever viewed on this node, so a walk is cheap.
pub(crate) fn cache_footprint(runtime_cache: &FsPath) -> (u64, u64) {
    let mut files = 0u64;
    let mut bytes = 0u64;
    let Ok(titles) = std::fs::read_dir(cache_root(runtime_cache)) else {
        return (0, 0);
    };
    for title in titles.flatten() {
        let Ok(entries) = std::fs::read_dir(title.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            // Temporaries (`.<n>.jpg.<uuid>.tmp`) and failure markers are not
            // thumbnails.
            if name.starts_with('.') || !name.ends_with(".jpg") {
                continue;
            }
            if let Ok(metadata) = entry.metadata() {
                if metadata.is_file() {
                    files += 1;
                    bytes += metadata.len();
                }
            }
        }
    }
    (files, bytes)
}

pub(crate) async fn enabled(state: &AppState) -> bool {
    let value = state
        .applied
        .setting(plurx_core::store::keys::CHAPTER_THUMBNAILS)
        .await
        .ok()
        .flatten();
    plurx_core::store::stored_switch(value.as_deref(), true)
}

/// The cache key names the file's identity and the recipe that made the
/// picture, so a replaced file or a changed recipe gets fresh thumbnails and
/// the old ones become an orphan directory the operator can see counted on the
/// Playback settings card, evicted with the playback budget or cleared with
/// the runtime cache.
pub(crate) fn title_dir(
    runtime_cache: &FsPath,
    file_id: i64,
    size: i64,
    mtime: i64,
    filter: &str,
) -> PathBuf {
    cache_root(runtime_cache).join(format!("{file_id}-{size}-{mtime}-{}", recipe(filter)))
}

/// The filter chain that shows a frame of `file` as an SDR JPEG at most 320
/// wide. An HDR or Dolby Vision source is tone-mapped; one this ffmpeg cannot
/// map has no thumbnail, because an unmapped frame is grey or green.
pub(crate) async fn filter_for(
    file: &plurx_core::domain::MediaFile,
) -> Result<String, crate::still_picture::NoRenderer> {
    use crate::still_picture::{filter, tools, Ending, STILL_WIDTH};
    filter(
        file,
        &format!("'min({STILL_WIDTH},iw)':-2"),
        Ending::Jpeg,
        tools().await,
    )
}

/// Digest the extraction arguments with placeholder source and seek values.
/// Each chapter's effective seek also keys its JPEG, failure marker and ETag.
fn recipe(filter: &str) -> String {
    use sha2::{Digest, Sha256};
    let placeholder = FsPath::new("source");
    let command = extract_command("ffmpeg", placeholder, 0, filter, FsPath::new("runtime"));
    let mut digest = Sha256::new();
    for arg in command.as_std().get_args() {
        digest.update(arg.as_encoded_bytes());
        digest.update(b"\0");
    }
    hex::encode(&digest.finalize()[..6])
}

pub(crate) fn cache_stem(index: usize, seek: i64) -> String {
    format!("{index}-{seek}")
}

fn etag(file_id: i64, size: i64, mtime: i64, filter: &str, stem: &str) -> String {
    format!("\"ch-{file_id}-{size}-{mtime}-{}-{stem}\"", recipe(filter))
}

fn seek_ms(chapter: &ChapterDto) -> i64 {
    let span = chapter.end_ms.saturating_sub(chapter.start_ms).max(0);
    chapter
        .start_ms
        .saturating_add(SEEK_OFFSET_MS.min(span / 2))
        .max(0)
}

/// GET /api/v1/files/:id/chapters/:index/thumb
pub async fn serve(
    _user: AuthUser,
    State(state): State<AppState>,
    Path((file_id, index)): Path<(i64, usize)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    refuse_when_off(&state).await?;
    let file = state
        .store
        .get_file(file_id)
        .await?
        .ok_or(ApiError::NotFound("file"))?;
    thumb_for_file(&state, &file, index, &headers).await
}

async fn refuse_when_off(state: &AppState) -> Result<(), ApiError> {
    if !enabled(state).await {
        REFUSED_OFF.fetch_add(1, Ordering::Relaxed);
        return Err(ApiError::NotFound("chapter thumbnails are off"));
    }
    Ok(())
}

/// One chapter thumbnail of a shared Source file already resolved under
/// current grant authority. The switch, cache, failure memo, permits and
/// extraction bound are the Local ones; the Source never sends a validator,
/// so this always answers the body.
pub(crate) async fn serve_for_file(
    state: &AppState,
    file: &plurx_core::domain::MediaFile,
    index: usize,
) -> Result<Response, ApiError> {
    refuse_when_off(state).await?;
    thumb_for_file(state, file, index, &HeaderMap::new()).await
}

async fn thumb_for_file(
    state: &AppState,
    file: &plurx_core::domain::MediaFile,
    index: usize,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let file_id = file.id;
    let probe = state.catalogue.get_file_probe_json(file_id).await?;
    let chapters = chapters_from_probe_json(probe.as_deref());
    let chapter = chapters.get(index).ok_or(ApiError::NotFound("chapter"))?;

    let seek = seek_ms(chapter);
    let stem = cache_stem(index, seek);
    let filter = filter_for(file)
        .await
        .map_err(|_| ApiError::NotFound("a tone map for this chapter thumbnail"))?;
    let etag = etag(file_id, file.size, file.mtime, &filter, &stem);
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value.split(',').any(|tag| {
                let tag = tag.trim();
                tag == "*" || tag == etag || tag.strip_prefix("W/") == Some(&etag)
            })
        })
    {
        return Ok(not_modified(&etag));
    }

    let dir = title_dir(
        &state.runtime_cache_dir,
        file_id,
        file.size,
        file.mtime,
        &filter,
    );
    let path = dir.join(format!("{stem}.jpg"));
    let read_pin = crate::playback_cache::pin(&path).map_err(|error| {
        ApiError::ServiceUnavailable(format!("chapter thumbnail cache is busy: {error}"))
    })?;
    if let Ok(bytes) = tokio::fs::read(&path).await {
        SERVED_CACHED.fetch_add(1, Ordering::Relaxed);
        return Ok(jpeg_response(bytes, &etag, read_pin));
    }
    let marker = dir.join(format!("{stem}.fail"));
    if recent_failure(&marker).await {
        return Err(ApiError::NotFound("chapter thumbnail could not be made"));
    }

    let waited_from = tokio::time::Instant::now();
    let Ok(permit) = tokio::time::timeout(PERMIT_WAIT, EXTRACT_PERMITS.acquire()).await else {
        return Ok(busy());
    };
    let permit =
        permit.map_err(|_| ApiError::ServiceUnavailable("extraction is shut down".to_owned()))?;
    // A request that queued behind the one that made this thumbnail finds it
    // on disk now. Two requests for one chapter that hold the two permits at
    // once both extract; the rename is atomic and the second simply replaces
    // an identical file.
    if let Ok(bytes) = tokio::fs::read(&path).await {
        drop(permit);
        SERVED_CACHED.fetch_add(1, Ordering::Relaxed);
        return Ok(jpeg_response(bytes, &etag, read_pin));
    }
    // The semaphore only caps this feature's fan-out. The node's CPU is
    // admitted like any other companion work: one thread, beside whatever
    // fits, refused while a viewer waits. A refusal answers quickly, without
    // a failure marker, so a grid of chapters does not stall behind one
    // fan-out slot while maintenance holds the node; the page retries.
    let Some(cpu) = plurxd_admission::request_helpers::admit_companion_helper(
        &state.transcode.admissions(),
        state.transcode.software_budget().await,
        (waited_from + PERMIT_WAIT).min(tokio::time::Instant::now() + CPU_ADMISSION_WAIT),
    )
    .await
    else {
        drop(permit);
        return Ok(busy());
    };
    let extraction = spawn_extraction(
        cpu,
        permit,
        state.transcode.admissions(),
        ThumbnailJob {
            ffmpeg_bin: crate::ffmpeg::ffmpeg_bin(),
            source: file.path.clone(),
            seek_ms: seek,
            filter,
            dir: dir.clone(),
            target: path.clone(),
            marker,
            runtime_cache: state.runtime_cache_dir.clone(),
            timeout: EXTRACT_TIMEOUT,
            file_id,
            chapter: index,
        },
    );
    match extraction.await {
        Ok(Ok(bytes)) => Ok(jpeg_response(bytes, &etag, read_pin)),
        Ok(Err(Unmade::Yielded)) => Ok(busy()),
        Ok(Err(Unmade::Failed(_))) => {
            Err(ApiError::NotFound("chapter thumbnail could not be made"))
        }
        // A panic or a runtime shutdown says nothing about the file.
        Err(_) => Err(ApiError::ServiceUnavailable(
            "chapter thumbnail extraction stopped".to_owned(),
        )),
    }
}

/// One chapter's extraction, owned by its task.
struct ThumbnailJob {
    ffmpeg_bin: String,
    source: PathBuf,
    seek_ms: i64,
    filter: String,
    dir: PathBuf,
    target: PathBuf,
    /// Where a failure is remembered, so the next page view does not retry.
    marker: PathBuf,
    runtime_cache: PathBuf,
    timeout: Duration,
    file_id: i64,
    chapter: usize,
}

/// Why an extraction made no thumbnail.
#[derive(Debug)]
enum Unmade {
    /// The source or the encoder failed. Remembered for [`FAILURE_TTL`].
    Failed(String),
    /// A viewer needed the thread. Says nothing about the file, so nothing
    /// is remembered and the page is told to come back.
    Yielded,
}

/// The extraction owns its CPU thread and fan-out slot in its own task, so
/// a viewer who navigates away cannot hand either back while ffmpeg runs.
/// Both are released only after `extract` returns, which is after the child
/// has been reaped: a timeout or a yield stops it and waits for it. The
/// task also records the outcome, so an abandoned extraction is counted and
/// its failure remembered like any other.
fn spawn_extraction(
    cpu: plurxd_admission::admission::TranscodePermit,
    fan_out: tokio::sync::SemaphorePermit<'static>,
    admissions: plurxd_admission::admission::Admissions,
    job: ThumbnailJob,
) -> tokio::task::JoinHandle<Result<Vec<u8>, Unmade>> {
    tokio::spawn(async move {
        let result = extract(&job, || admissions.live_capacity_is_waiting()).await;
        drop(cpu);
        drop(fan_out);
        record_outcome(&job, &result).await;
        result
    })
}

async fn record_outcome(job: &ThumbnailJob, result: &Result<Vec<u8>, Unmade>) {
    match result {
        Ok(_) => {
            GENERATED.fetch_add(1, Ordering::Relaxed);
        }
        Err(Unmade::Yielded) => {
            tracing::debug!(
                file_id = job.file_id,
                chapter = job.chapter,
                "chapter thumbnail extraction yielded to a waiting viewer"
            );
        }
        Err(Unmade::Failed(reason)) => {
            FAILED.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(
                file_id = job.file_id,
                chapter = job.chapter,
                path = %job.source.display(),
                reason,
                "chapter thumbnail extraction failed"
            );
            let reason = reason.as_bytes();
            let reason = &reason[..reason.len().min(4096)];
            if let Ok(reservation) =
                crate::playback_cache::reserve(&job.marker, reason.len() as u64).await
            {
                if tokio::fs::write(&job.marker, reason).await.is_ok() {
                    if let Some(reservation) = reservation {
                        reservation.commit(reason.len() as u64);
                    }
                }
            }
        }
    }
}

/// Busy is not a failure: no marker is written, nothing is cached, and the
/// page is told when to ask again.
fn busy() -> Response {
    let mut response = ApiError::ServiceUnavailable(
        "chapter thumbnail extraction is busy; try again shortly".to_owned(),
    )
    .into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::RETRY_AFTER,
        HeaderValue::from_static(BUSY_RETRY_AFTER_SECS),
    );
    response
}

async fn recent_failure(marker: &FsPath) -> bool {
    match tokio::fs::metadata(marker).await {
        Ok(metadata) => metadata
            .modified()
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age < FAILURE_TTL),
        Err(_) => false,
    }
}

/// Counts an extraction as running for exactly as long as its future lives,
/// and removes the temporary output if that future is dropped mid-way — a
/// viewer navigating away cancels the image load, hyper drops the handler at
/// its await, and without this the counter would read "running" forever and
/// the half-written temporary would sit beside the thumbnails.
struct InFlight {
    temporary: PathBuf,
}

impl InFlight {
    fn begin(temporary: PathBuf) -> Self {
        IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
        Self { temporary }
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, Ordering::Relaxed);
        let _ = std::fs::remove_file(&self.temporary);
    }
}

/// How often a running extraction checks whether a viewer needs its thread.
const YIELD_POLL: Duration = Duration::from_millis(100);

async fn extract(job: &ThumbnailJob, yield_wanted: impl Fn() -> bool) -> Result<Vec<u8>, Unmade> {
    let failed = Unmade::Failed;
    let reservation = crate::playback_cache::reserve(&job.dir, MAX_THUMB_BYTES)
        .await
        .map_err(|error| failed(format!("chapter thumbnail disk budget: {error}")))?;
    tokio::fs::create_dir_all(&job.dir)
        .await
        .map_err(|error| failed(format!("could not create {}: {error}", job.dir.display())))?;
    let temporary = job.dir.join(format!(
        ".{}.{}.tmp",
        job.target
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("thumb"),
        uuid::Uuid::new_v4().simple()
    ));
    let in_flight = InFlight::begin(temporary.clone());
    let mut command = extract_command(
        &job.ffmpeg_bin,
        &job.source,
        job.seek_ms,
        &job.filter,
        &job.runtime_cache,
    );
    let child = crate::ffmpeg::BoundedDiagnosticChild::spawn_piped_output(
        &mut command,
        crate::process_control::ChildWork::background("chapter thumbnail"),
    )
    .map_err(|error| failed(error.to_string()))?;
    // A timeout or a waiting viewer stops the child cooperatively: the
    // output future kills it and then waits for it, so this returns only
    // once it is reaped. Dropping the future instead would reap it on a
    // detached task, after the caller had already released its thread.
    let stop = tokio_util::sync::CancellationToken::new();
    let output = child.output_to_bounded_file_cancellable(&temporary, MAX_THUMB_BYTES, &stop);
    tokio::pin!(output);
    let deadline = tokio::time::sleep(job.timeout);
    tokio::pin!(deadline);
    let mut poll = tokio::time::interval(YIELD_POLL);
    let mut stopped = None;
    let generated = loop {
        tokio::select! {
            result = &mut output => break result,
            () = &mut deadline, if stopped.is_none() => {
                stopped = Some(failed(format!(
                    "ffmpeg timed out after {} ms",
                    job.timeout.as_millis()
                )));
                stop.cancel();
            }
            _ = poll.tick(), if stopped.is_none() => {
                if yield_wanted() {
                    stopped = Some(Unmade::Yielded);
                    stop.cancel();
                }
            }
        }
    };
    let outcome = match (stopped, generated) {
        (Some(reason), _) => Err(reason),
        (None, Ok((status, _))) if status.success() => Ok(()),
        (None, Ok((status, diagnostics))) => {
            Err(failed(format!("ffmpeg exited {status}: {diagnostics}")))
        }
        (None, Err(error)) => Err(failed(error.to_string())),
    };
    if let Err(error) = outcome {
        let _ = tokio::fs::remove_file(&temporary).await;
        return Err(error);
    }
    let bytes = tokio::fs::read(&temporary)
        .await
        .map_err(|error| failed(error.to_string()))?;
    // ffmpeg can exit 0 having written nothing when the seek lands past the
    // last frame; an empty file is a failure, not a thumbnail.
    if bytes.is_empty() {
        let _ = tokio::fs::remove_file(&temporary).await;
        return Err(failed("ffmpeg produced no frame".to_owned()));
    }
    tokio::fs::rename(&temporary, &job.target)
        .await
        .map_err(|error| failed(error.to_string()))?;
    // The temporary is now the thumbnail; the guard must not remove it.
    drop(in_flight);
    if let Some(reservation) = reservation {
        reservation.commit(bytes.len() as u64);
    }
    Ok(bytes)
}

/// The extraction child, built separately so a test can read its argv.
fn extract_command(
    ffmpeg_bin: &str,
    source: &FsPath,
    seek_ms: i64,
    filter: &str,
    runtime_cache: &FsPath,
) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(ffmpeg_bin);
    command.args(["-nostdin", "-hide_banner", "-loglevel", "error"]);
    // Input-side seek: the demuxer jumps to the nearest keyframe before the
    // mark and decodes forward from there, which is the cheap seek.
    command.args(["-ss", &format!("{}.{:03}", seek_ms / 1000, seek_ms % 1000)]);
    // The admission charges one thread, so the child uses one: the decoder
    // would otherwise take every core for the frames between the keyframe
    // and the mark.
    command.args(["-threads", "1", "-filter_threads", "1"]);
    command.arg("-i");
    command.arg(source);
    command.args([
        // `V` skips attached pictures — a cover stored as a video stream would
        // otherwise be the "first video stream" of the file.
        "-map",
        "0:V:0",
        "-an",
        "-sn",
        "-frames:v",
        "1",
        "-vf",
        filter,
        "-threads",
        "1",
        "-q:v",
        "4",
        "-f",
        "image2pipe",
        "-vcodec",
        "mjpeg",
        "pipe:1",
    ]);
    crate::producer_spawn::configure_ffmpeg_runtime(&mut command, runtime_cache);
    command
}

struct PinnedThumbnail {
    bytes: Option<Vec<u8>>,
    _pin: Option<crate::playback_cache::CachePin>,
}
impl futures_util::Stream for PinnedThumbnail {
    type Item = Result<bytes::Bytes, std::convert::Infallible>;
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        _context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::task::Poll::Ready(self.bytes.take().map(|bytes| Ok(bytes::Bytes::from(bytes))))
    }
}

pub(super) fn jpeg_response(
    bytes: Vec<u8>,
    etag: &str,
    pin: Option<crate::playback_cache::CachePin>,
) -> Response {
    let length = bytes.len();
    let mut response = axum::body::Body::from_stream(PinnedThumbnail {
        bytes: Some(bytes),
        _pin: pin,
    })
    .into_response();
    if let Ok(value) = HeaderValue::from_str(&length.to_string()) {
        response.headers_mut().insert(header::CONTENT_LENGTH, value);
    }
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(CACHE_CONTROL),
    );
    if let Ok(value) = HeaderValue::from_str(etag) {
        headers.insert(header::ETAG, value);
    }
    response
}

fn not_modified(etag: &str) -> Response {
    let mut response = StatusCode::NOT_MODIFIED.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(CACHE_CONTROL),
    );
    if let Ok(value) = HeaderValue::from_str(etag) {
        headers.insert(header::ETAG, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILTER: &str = "scale='min(320,iw)':-2:flags=lanczos,format=yuvj420p";

    fn chapter(start_ms: i64, end_ms: i64) -> ChapterDto {
        ChapterDto {
            index: 0,
            title: String::new(),
            start_ms,
            end_ms,
        }
    }

    #[tokio::test]
    async fn shared_budget_refuses_thumbnail_before_starting_child_or_writing() {
        let temporary = tempfile::tempdir().expect("temporary");
        let runtime = std::fs::canonicalize(temporary.path()).expect("canonical runtime");
        let store =
            std::sync::Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let budget = crate::playback_cache::authority_budget_fixture(store, vec![runtime.clone()]);
        budget.configure_for_test(0);
        let directory = title_dir(&runtime, 1, 2, 3, FILTER);
        let mut job = thumbnail_job(&runtime, FsPath::new("/does-not-exist"), EXTRACT_TIMEOUT);
        job.source = PathBuf::from("/missing-media");
        let Err(Unmade::Failed(error)) = extract(&job, || false).await else {
            panic!("closed disk budget");
        };
        assert!(error.contains("disk budget"), "{error}");
        assert!(
            !directory.exists(),
            "refusal precedes any output directory or child"
        );
    }

    #[tokio::test]
    async fn thumbnail_response_keeps_cache_pinned_until_body_is_dropped() {
        let temporary = tempfile::tempdir().expect("temporary");
        let runtime = std::fs::canonicalize(temporary.path()).expect("canonical runtime");
        let directory = title_dir(&runtime, 1, 2, 3, FILTER);
        std::fs::create_dir_all(&directory).expect("directory");
        let path = directory.join("0.jpg");
        std::fs::write(&path, vec![0x5a; 8192]).expect("thumbnail");
        let store =
            std::sync::Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let budget = crate::playback_cache::authority_budget_fixture(store, vec![runtime.clone()]);
        crate::playback_cache::chapter_thumbs::register_playback_cache(&budget, &runtime);
        budget.configure_for_test(0);
        let pin = crate::playback_cache::pin(&path).expect("reader pin");
        let response = jpeg_response(vec![0x5a; 8192], "thumbnail", pin);
        assert_eq!(budget.sweep().await.expect("active sweep").protected, 1);
        assert!(path.exists());
        drop(response);
        assert_eq!(budget.sweep().await.expect("idle sweep").evicted, 1);
        assert!(!path.exists());
    }

    #[test]
    fn busy_answers_retry_without_caching() {
        let response = busy();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.headers().get(header::RETRY_AFTER),
            Some(&HeaderValue::from_static(BUSY_RETRY_AFTER_SECS))
        );
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static("no-store"))
        );
    }

    fn thumbnail_job(runtime: &FsPath, encoder: &FsPath, timeout: Duration) -> ThumbnailJob {
        let dir = title_dir(runtime, 1, 2, 3, FILTER);
        ThumbnailJob {
            ffmpeg_bin: encoder.to_string_lossy().into_owned(),
            source: runtime.join("source.mkv"),
            seek_ms: 0,
            filter: FILTER.into(),
            target: dir.join("0.jpg"),
            marker: dir.join("0.fail"),
            dir,
            runtime_cache: runtime.to_path_buf(),
            timeout,
            file_id: 1,
            chapter: 0,
        }
    }

    /// A runtime cache with room, and a stand-in encoder running `script`.
    #[cfg(unix)]
    fn encoder_fixture(script: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let temporary = tempfile::tempdir().expect("temporary");
        let runtime = std::fs::canonicalize(temporary.path()).expect("canonical runtime");
        let store =
            std::sync::Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let budget = crate::playback_cache::authority_budget_fixture(store, vec![runtime.clone()]);
        crate::playback_cache::chapter_thumbs::register_playback_cache(&budget, &runtime);
        budget.configure_for_test(64 * 1024 * 1024);
        let encoder = runtime.join("encoder");
        crate::write_test_executable(&encoder, format!("#!/bin/sh\n{script}\n"), 0o700);
        (temporary, runtime, encoder)
    }

    async fn companion_thread(
        admissions: &plurxd_admission::admission::Admissions,
    ) -> plurxd_admission::admission::TranscodePermit {
        plurxd_admission::request_helpers::admit_companion_helper(
            admissions,
            4,
            tokio::time::Instant::now(),
        )
        .await
        .expect("one thread fits")
    }

    #[cfg(unix)]
    fn process_is_gone(pid: i32) -> bool {
        // SAFETY: signal 0 only checks that the pid exists.
        unsafe { libc::kill(pid, 0) != 0 }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_abandoned_request_keeps_its_thread_until_the_encoder_exits() {
        static FAN_OUT: Semaphore = Semaphore::const_new(1);
        let (_temporary, runtime, encoder) = encoder_fixture("sleep 1\nprintf frame");
        let admissions = plurxd_admission::admission::Admissions::new();
        let cpu = companion_thread(&admissions).await;
        let fan_out = FAN_OUT.acquire().await.expect("fan-out slot");
        let job = thumbnail_job(&runtime, &encoder, EXTRACT_TIMEOUT);
        let target = job.target.clone();
        let extraction = spawn_extraction(cpu, fan_out, admissions.clone(), job);
        // The viewer navigates away: nobody awaits the extraction any more.
        drop(extraction);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            admissions.software_in_use(),
            1,
            "the thread stays charged while the encoder runs"
        );
        assert!(
            FAN_OUT.try_acquire().is_err(),
            "and so does the fan-out slot"
        );
        let released = tokio::time::timeout(Duration::from_secs(10), async {
            while admissions.software_in_use() != 0 || FAN_OUT.available_permits() == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(released.is_ok(), "both return once the encoder exits");
        assert_eq!(std::fs::read(&target).expect("thumbnail"), b"frame");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_timed_out_encoder_is_reaped_before_its_thread_returns() {
        static FAN_OUT: Semaphore = Semaphore::const_new(1);
        let (_temporary, runtime, encoder) = encoder_fixture("echo $$ > \"$0.pid\"\nexec sleep 30");
        let admissions = plurxd_admission::admission::Admissions::new();
        let cpu = companion_thread(&admissions).await;
        let fan_out = FAN_OUT.acquire().await.expect("fan-out slot");
        let job = thumbnail_job(&runtime, &encoder, Duration::from_millis(500));
        let marker = job.marker.clone();
        let extraction = spawn_extraction(cpu, fan_out, admissions.clone(), job);
        let pid_file = PathBuf::from(format!("{}.pid", encoder.display()));
        let pid = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(pid) = std::fs::read_to_string(&pid_file)
                    .ok()
                    .and_then(|text| text.trim().parse::<i32>().ok())
                {
                    break pid;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("encoder started");
        // Watch for the thread coming back, and check the encoder is gone at
        // that moment, not merely later.
        let gone_at_release = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if admissions.software_in_use() == 0 {
                    break process_is_gone(pid);
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("thread returns after the timeout");
        assert!(
            gone_at_release,
            "the encoder was reaped before the thread returned"
        );
        let result = extraction.await.expect("task");
        assert!(
            matches!(&result, Err(Unmade::Failed(reason)) if reason.contains("timed out")),
            "{result:?}"
        );
        assert!(marker.exists(), "a timeout is remembered as a failure");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_extraction_yields_its_thread_to_a_waiting_viewer_without_a_failure_marker() {
        static FAN_OUT: Semaphore = Semaphore::const_new(1);
        let (_temporary, runtime, encoder) = encoder_fixture("exec sleep 30");
        let admissions = plurxd_admission::admission::Admissions::new();
        let cpu = companion_thread(&admissions).await;
        let fan_out = FAN_OUT.acquire().await.expect("fan-out slot");
        let job = thumbnail_job(&runtime, &encoder, EXTRACT_TIMEOUT);
        let marker = job.marker.clone();
        let extraction = spawn_extraction(cpu, fan_out, admissions.clone(), job);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let viewer = admissions.wait_for_slot();
        let result = tokio::time::timeout(Duration::from_secs(5), extraction)
            .await
            .expect("yields promptly")
            .expect("task");
        assert!(matches!(result, Err(Unmade::Yielded)), "{result:?}");
        assert_eq!(admissions.software_in_use(), 0, "the thread went back");
        assert!(!marker.exists(), "yielding says nothing about the file");
        drop(viewer);
    }

    #[test]
    fn seek_lands_two_seconds_in_but_never_past_the_midpoint() {
        assert_eq!(seek_ms(&chapter(0, 600_000)), 2_000);
        assert_eq!(seek_ms(&chapter(566_000, 866_000)), 568_000);
        // A three-second chapter seeks to its midpoint, not two seconds in.
        assert_eq!(seek_ms(&chapter(10_000, 13_000)), 11_500);
        assert_eq!(seek_ms(&chapter(10_000, 10_000)), 10_000);
    }

    #[test]
    fn extraction_argv_seeks_on_the_input_and_takes_one_scaled_frame() {
        let command = extract_command(
            "ffmpeg",
            FsPath::new("/media/Movies/Title (1993)/title.mkv"),
            568_250,
            FILTER,
            FsPath::new("/cache"),
        );
        let argv: Vec<String> = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let ss = argv.iter().position(|arg| arg == "-ss").expect("-ss");
        let input = argv.iter().position(|arg| arg == "-i").expect("-i");
        assert!(ss < input, "the seek must precede the input: {argv:?}");
        assert_eq!(argv[ss + 1], "568.250");
        assert!(argv.windows(2).any(|w| w == ["-frames:v", "1"]), "{argv:?}");
        // One admitted thread: the decoder, the filter graph and the encoder
        // are each held to one.
        let before_input = &argv[..input];
        assert!(
            before_input.windows(2).any(|w| w == ["-threads", "1"]),
            "{argv:?}"
        );
        assert!(
            before_input
                .windows(2)
                .any(|w| w == ["-filter_threads", "1"]),
            "{argv:?}"
        );
        assert!(
            argv[input..].windows(2).any(|w| w == ["-threads", "1"]),
            "{argv:?}"
        );
        assert!(argv.windows(2).any(|w| w == ["-map", "0:V:0"]), "{argv:?}");
        let vf = argv.iter().position(|arg| arg == "-vf").expect("-vf");
        assert!(argv[vf + 1].contains("min(320,iw)"), "{argv:?}");
        assert_eq!(argv.last().map(String::as_str), Some("pipe:1"));
        let env: Vec<(String, String)> = command
            .as_std()
            .get_envs()
            .filter_map(|(key, value)| {
                Some((
                    key.to_string_lossy().into_owned(),
                    value?.to_string_lossy().into_owned(),
                ))
            })
            .collect();
        assert!(env.contains(&("XDG_CACHE_HOME".to_owned(), "/cache/gpu-cache".to_owned())));
        assert!(env.contains(&("CUDA_CACHE_DISABLE".to_owned(), "1".to_owned())));
        assert!(env.contains(&("MESA_SHADER_CACHE_DISABLE".to_owned(), "true".to_owned())));
    }

    #[test]
    fn cache_key_names_the_file_identity_and_the_recipe() {
        let dir = title_dir(
            FsPath::new("/cache"),
            70,
            7_100_000_000,
            1_700_000_000,
            FILTER,
        );
        assert_eq!(
            dir,
            PathBuf::from(format!(
                "/cache/chapter-thumbs/70-7100000000-1700000000-{}",
                recipe(FILTER)
            ))
        );
        assert_eq!(recipe(FILTER).len(), 12);
        assert!(recipe(FILTER).bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn etag_and_disk_key_carry_the_same_recipe() {
        let dir = title_dir(FsPath::new("/cache"), 7, 123, 456, FILTER);
        let key = dir
            .file_name()
            .expect("title dir")
            .to_string_lossy()
            .into_owned();
        let stem = cache_stem(3, seek_ms(&chapter(10_000, 13_000)));
        let changed = cache_stem(3, seek_ms(&chapter(10_000, 14_000)));
        assert_eq!(stem, "3-11500");
        assert_ne!(stem, changed);
        assert_eq!(
            etag(7, 123, 456, FILTER, &stem),
            format!("\"ch-{key}-{stem}\"")
        );
        assert_ne!(
            etag(7, 123, 456, FILTER, &stem),
            etag(7, 123, 456, FILTER, &changed)
        );
    }

    #[test]
    fn recipe_covers_every_extraction_argument_but_the_source() {
        // The digest must follow what the child is told to do: a different
        // width or quality in the real command has to change the key. Rebuild
        // the digest from a command whose one argument differs and check the
        // derivation is sensitive to it, while the source path and runtime
        // cache (per-node facts, not recipe) are left out by construction.
        use sha2::{Digest, Sha256};
        let digest_of = |args: &[std::ffi::OsString]| {
            let mut digest = Sha256::new();
            for arg in args {
                digest.update(arg.as_encoded_bytes());
                digest.update(b"\0");
            }
            hex::encode(&digest.finalize()[..6])
        };
        let args = |source: &str, runtime: &str| {
            extract_command(
                "ffmpeg",
                FsPath::new(source),
                0,
                FILTER,
                FsPath::new(runtime),
            )
            .as_std()
            .get_args()
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>()
        };
        let canonical = args("source", "runtime");
        assert_eq!(digest_of(&canonical), recipe(FILTER));
        assert_eq!(
            args("source", "/elsewhere"),
            canonical,
            "runtime cache is not recipe"
        );
        let mut changed = canonical.clone();
        let quality = changed.iter().position(|arg| arg == "-q:v").expect("-q:v") + 1;
        changed[quality] = "5".into();
        assert_ne!(digest_of(&changed), recipe(FILTER));
    }

    /// A muted HDR10 red through the real extraction. Shown unmapped, its PQ
    /// code values are a greyish brown, red only 0x30 above green; mapped, it
    /// is the strong red the film has.
    #[tokio::test]
    async fn an_hdr_chapter_is_shown_in_its_own_colours() {
        use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
        let directory = tempfile::tempdir().expect("temporary");
        let root = std::fs::canonicalize(directory.path()).expect("canonical");
        let source = root.join("hdr.mkv");
        let made = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
            .args(["-nostdin", "-loglevel", "error", "-f", "lavfi", "-i"])
            .arg("color=c=0x906050:s=640x360:r=1:d=4,format=yuv420p10le")
            .args(["-c:v", "ffv1", "-color_primaries", "bt2020"])
            .args(["-color_trc", "smpte2084", "-colorspace", "bt2020nc"])
            .arg(&source)
            .status();
        if !made.is_ok_and(|status| status.success()) || !crate::still_picture::tools().await.zscale
        {
            eprintln!("skipping: ffmpeg with zscale not installed");
            return;
        }
        let store: std::sync::Arc<dyn plurx_core::store::Store> =
            std::sync::Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let library = store
            .create_library(&NewLibrary {
                name: "films".into(),
                kind: LibraryKind::Movies,
                paths: vec![root.clone()],
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "film".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let probe = ProbeResult {
            hdr: Some("hdr10".into()),
            width: Some(640),
            height: Some(360),
            ..Default::default()
        };
        let id = store
            .upsert_file(item, source.to_str().expect("path"), 1, 1, &probe)
            .await
            .expect("file");
        let file = store.get_file(id).await.expect("read").expect("row");
        let mut job = thumbnail_job(&root, FsPath::new("ffmpeg"), EXTRACT_TIMEOUT);
        job.ffmpeg_bin = crate::ffmpeg::ffmpeg_bin();
        job.source = source;
        job.filter = filter_for(&file).await.expect("a tone map");
        let jpeg = extract(&job, || false).await.expect("a thumbnail");
        let still = root.join("still.jpg");
        std::fs::write(&still, jpeg).expect("still");
        let pixel = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
            .args(["-nostdin", "-loglevel", "error", "-i"])
            .arg(&still)
            .args(["-vf", "scale=1:1,format=rgb24", "-f", "rawvideo", "-"])
            .output()
            .expect("decode")
            .stdout;
        assert_eq!(pixel.len(), 3);
        assert!(
            i32::from(pixel[0]) - i32::from(pixel[1]) > 100,
            "the red of the film: {pixel:?}"
        );
    }

    #[test]
    fn footprint_counts_only_files_under_title_directories() {
        let tmp = tempfile::tempdir().expect("tempdir");
        assert_eq!(cache_footprint(tmp.path()), (0, 0));
        let title = title_dir(tmp.path(), 1, 2, 3, FILTER);
        std::fs::create_dir_all(&title).expect("dir");
        std::fs::write(title.join("0.jpg"), b"abcd").expect("write");
        std::fs::write(title.join("1.jpg"), b"ab").expect("write");
        std::fs::create_dir_all(title.join("not-a-thumb")).expect("dir");
        std::fs::write(title.join("2.fail"), b"seek failed").expect("write");
        std::fs::write(title.join(".3.jpg.abc.tmp"), b"partial").expect("write");
        assert_eq!(cache_footprint(tmp.path()), (2, 6));
    }
}
