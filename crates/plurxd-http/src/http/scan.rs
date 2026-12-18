//! On-demand indexing of a library path.
//!
//! Integrations use the scoped-key endpoint at `/api/v1/scan`. Cinema admins
//! use the library-scoped Add File endpoint with their web session. Both
//! submit work through the durable targeted-scan queue.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::request::Parts;
use axum::http::HeaderValue;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use plurx_core::domain::{scopes, Library, LibraryKind};
use plurx_core::scan::containment::{self, PathClass};
use plurx_core::scan::TargetError;
use plurx_core::store::scan_request_v2::{ExpectedFile, PlacedReport, ScanRequestV2Seed};
use serde::{Deserialize, Serialize};

use super::error::ApiError;
use super::extract::{AdminUser, ScopedKey};
use crate::state::{AppState, BookHints, IdHints, ScanAdmission, ScanRequest};

#[derive(Debug, Deserialize, Default)]
pub struct Ids {
    #[serde(default)]
    pub tmdb: Option<i64>,
    #[serde(default)]
    pub imdb: Option<String>,
}

/// Explicit metadata for a Curator-managed book edition. These fields are
/// facts Curator already has at import time; carrying them avoids a second
/// provider match and, importantly, gives Cinema proof for relating ebook and
/// audiobook editions without guessing from title + author.
#[derive(Debug, Deserialize)]
pub struct BookMetadataBody {
    pub title: Option<String>,
    pub author: Option<String>,
    pub medium: String,
    pub work_id: String,
    pub edition_id: String,
    pub cover_url: Option<String>,
}

/// One file the caller placed under `path` (contract v2 §4.2).
#[derive(Debug, Deserialize)]
pub struct ExpectedFileBody {
    pub path: String,
    pub bytes: i64,
    pub mtime_ns: i64,
}

#[derive(Debug, Deserialize)]
pub struct ScanRequestBody {
    /// Absolute path — a directory or a single file. Optional only so that a
    /// `probe_paths` connection test can omit it; a scan without it is a 400
    /// `path_required` from the handler, not the extractor's 422.
    #[serde(default)]
    pub path: Option<String>,
    /// Curator's idempotency key, `<transfer>/<generation>/<dir>/<attempt>`.
    /// A repeated key returns the request it created; a new attempt suffix
    /// is a new request.
    #[serde(default)]
    pub request_key: Option<String>,
    /// Hold the response up to this long (capped at 15 s) for the result.
    #[serde(default)]
    pub wait_ms: Option<u64>,
    /// The media files this import placed under `path`. Each is probed
    /// whatever its size and mtime say, and reported per file.
    #[serde(default)]
    pub expected_files: Option<Vec<ExpectedFileBody>>,
    /// Files, or folders once emptied and removed, under `path` that no
    /// longer exist (contract amendment `removed_paths`). With any named the
    /// request is probe-only: plurx looks at exactly `expected_files` and
    /// these, walks nothing else, and reports each as `gone`, `unknown`,
    /// `present` or `retained`.
    #[serde(default)]
    pub removed_paths: Option<Vec<String>>,
    /// Like `removed_paths`, but the title is kept (contract amendment
    /// `offload`): each path's file records are removed and the item stays,
    /// marked offloaded once it has no files left. Probe-only. Send it only to
    /// a cinema that advertises `offload`; an older node refuses the request
    /// rather than deleting the title.
    #[serde(default)]
    pub offloaded_paths: Option<Vec<String>>,
    /// Record exactly `expected_files` and walk nothing, even at a library
    /// root, and never share a pass with a request that did not ask for it.
    /// Default `false`; a request with `removed_paths` is always probe-only.
    #[serde(default)]
    pub probe_only: Option<bool>,
    /// Connection test (contract v2 §5.3): with this set and `path` absent,
    /// answer which of these library roots plurx can see. Each must be a
    /// configured root or lie under one; anything else is listed under
    /// `outside_roots` and never `stat`ed.
    #[serde(default)]
    pub probe_paths: Option<Vec<String>>,
    #[serde(default)]
    pub ids: Option<Ids>,
    /// `movie` | `episode` | `season` | `book`. Advisory: the library's own kind
    /// decides how a file is parsed, so this is only used to pick which item an
    /// id applies to. Exact Curator book identity travels in `book`, not here.
    #[serde(default)]
    pub hint: Option<String>,
    /// For episodes, the id of the SHOW — an episode's own tmdb id is not
    /// what identifies the series it belongs to.
    #[serde(default)]
    pub series: Option<Ids>,
    /// Present on paired Curator book imports. Omitted by older Curator builds
    /// and by every non-book caller.
    #[serde(default)]
    pub book: Option<BookMetadataBody>,
    /// Echoed back and logged, so one grep reconstructs a transfer across
    /// every application it passed through.
    #[serde(default)]
    pub correlation_id: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Serialize)]
pub struct ScanAccepted {
    pub status: &'static str,
    pub request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
}

/// The longest a `POST /scan` holds its response for a result.
pub const MAX_WAIT_MS: u64 = 15_000;
/// How long a caller should wait before retrying a `path_unreadable`.
pub const PATH_UNREADABLE_RETRY_S: u64 = 60;

/// POST /api/v1/scan (scope `scan:trigger`)
pub async fn scan(
    State(state): State<AppState>,
    parts: Parts,
    Json(body): Json<ScanRequestBody>,
) -> Result<Response, ApiError> {
    let mut parts = parts;
    let key = ScopedKey::require(&mut parts, &state, scopes::SCAN_TRIGGER).await?;
    // Counted here, before the path is resolved: a request rejected for a
    // path-mapping mistake still proves the other application reached plurx
    // with a working key, and that is the first thing anyone debugging this
    // needs to rule in or out.
    state.jobs.metrics().count_notification();

    if let Some(probe) = body.probe_paths.as_deref() {
        if body.path.is_some() {
            // A connection test and a scan are different requests; guessing
            // which one the caller meant would silently drop the other.
            return Err(ApiError::Typed {
                status: StatusCode::BAD_REQUEST,
                code: "probe_paths_with_path",
                message: "`probe_paths` is a connection test and takes no `path`".into(),
            });
        }
        return probe_paths(&state, probe).await;
    }
    let Some(raw_path) = body.path.clone() else {
        return Err(ApiError::Typed {
            status: StatusCode::BAD_REQUEST,
            code: "path_required",
            message: "`path` is required unless the request is a `probe_paths` test".into(),
        });
    };
    let path = PathBuf::from(&raw_path);
    if !path.is_absolute() {
        return Err(ApiError::BadRequest(format!(
            "`{raw_path}` is not an absolute path — plurx and the caller may not share a \
             working directory, so relative paths cannot be resolved"
        )));
    }
    let request_key = body.request_key.clone().unwrap_or_default();
    let expected_files = body
        .expected_files
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|file| ExpectedFile {
            path: file.path.clone(),
            bytes: file.bytes,
            mtime_ns: file.mtime_ns,
        })
        .collect::<Vec<_>>();
    if expected_files
        .iter()
        .any(|file| !std::path::Path::new(&file.path).is_absolute())
    {
        return Err(ApiError::BadRequest(
            "every `expected_files[].path` must be absolute".to_owned(),
        ));
    }
    let removed_paths = body.removed_paths.clone().unwrap_or_default();
    let scope = containment::lexical(&path);
    if removed_paths.iter().any(|removed| {
        let removed = std::path::Path::new(removed);
        !removed.is_absolute() || !containment::lexical(removed).starts_with(&scope)
    }) {
        return Err(ApiError::BadRequest(
            "every `removed_paths[]` entry must be absolute and under `path`".to_owned(),
        ));
    }
    let offloaded_paths = body.offloaded_paths.clone().unwrap_or_default();
    if offloaded_paths.iter().any(|offloaded| {
        let offloaded = std::path::Path::new(offloaded);
        !offloaded.is_absolute() || !containment::lexical(offloaded).starts_with(&scope)
    }) {
        return Err(ApiError::BadRequest(
            "every `offloaded_paths[]` entry must be absolute and under `path`".to_owned(),
        ));
    }
    let seed = ScanRequestV2Seed {
        key_id: key.0.id,
        key_hash: key.0.key_hash.clone(),
        request_key,
        expected_files,
        removed_paths,
        offloaded_paths,
        probe_only: body.probe_only.unwrap_or(false),
    };
    let probe_only = seed.is_probe_only();
    seed.validate()
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    let wait = Duration::from_millis(body.wait_ms.unwrap_or(0).min(MAX_WAIT_MS));

    // Idempotency first: a lost response must not become a second request.
    if !seed.request_key.is_empty() {
        if let Some(existing) = state
            .store
            .scan_request_by_key(&seed.key_hash, &seed.request_key)
            .await?
        {
            return answer(&state, &existing, wait, body.correlation_id.clone(), None).await;
        }
    }
    if body
        .series
        .as_ref()
        .and_then(|series| series.tmdb)
        .is_some_and(|tmdb_id| tmdb_id <= 0)
    {
        return Err(ApiError::BadRequest(
            "`series.tmdb` must be a positive integer".to_owned(),
        ));
    }

    // plurx resolves the library, so the caller never needs to know plurx's
    // library ids — one less thing to keep in sync between two applications.
    // Containment is lexical first, so "not ours" (permanent) is never
    // confused with "ours, but the share is not mounted right now".
    let libraries = state.store.list_libraries().await?;
    let classified = {
        let libraries = libraries.clone();
        let path = path.clone();
        tokio::task::spawn_blocking(move || {
            // A removal-only request may name a folder that is itself gone
            // as its common parent: scope it to the nearest folder that still
            // exists, which every path it names lies under too.
            let path = if probe_only {
                containment::nearest_existing(&libraries, &path)
            } else {
                path
            };
            match containment::classify_path(&libraries, &path) {
                PathClass::Outside { roots } => Err(Err(roots)),
                PathClass::Unreadable { root, error } => Err(Ok((root, error))),
                PathClass::Inside { library, .. } => Ok((library.id, path)),
            }
        })
        .await
        .map_err(|error| ApiError::Internal(format!("path classification: {error}")))?
    };
    let (classified, path) = match classified {
        Ok((id, scoped)) => (Ok(id), scoped),
        Err(error) => (Err(error), path),
    };
    let library = match classified {
        Ok(id) => libraries
            .iter()
            .find(|library| library.id == id)
            .ok_or_else(|| ApiError::Internal("classified library vanished".into()))?,
        Err(Err(roots)) => return Err(outside_roots(&raw_path, roots)),
        Err(Ok((root, error))) => return Ok(path_unreadable(&raw_path, &root, &error)),
    };

    let book = body.book.as_ref().map(validate_book_hints).transpose()?;
    if book.is_some() && library.kind != plurx_core::domain::LibraryKind::Books {
        return Err(ApiError::BadRequest(
            "`book` metadata is accepted only for a Books library path".to_owned(),
        ));
    }

    let request_id = format!("sr-{}", uuid::Uuid::new_v4().simple());
    // Persist hints with the request before acknowledging it. An eligible
    // cluster worker applies them when it scans, including after a restart.
    let episodeish = matches!(body.hint.as_deref(), Some("episode") | Some("season"))
        || body.series.as_ref().is_some_and(|s| s.tmdb.is_some());
    // A series import deliberately carries the SHOW id in `series`, with no
    // item-level `ids` object. Keying this Option off `body.ids` alone drops
    // exactly the hint TV imports send, leaving the targeted scan to guess
    // from the folder name instead of using the manager's authoritative id.
    let ids = (body.ids.is_some() || body.series.is_some()).then(|| IdHints {
        tmdb: body.ids.as_ref().and_then(|i| i.tmdb),
        imdb: body.ids.as_ref().and_then(|i| i.imdb.clone()),
        series_tmdb: body.series.as_ref().and_then(|s| s.tmdb),
        episodeish,
    });
    let req = ScanRequest {
        id: request_id.clone(),
        library_id: library.id,
        path: path.clone(),
        ids,
        book,
        correlation_id: body.correlation_id.clone(),
        source: body.source.clone(),
    };

    submit_scan(&state, req, seed, wait, None).await
}

const ADMIN_FILE_REQUEST_PREFIX: &str = "sr-manual-";

#[derive(Deserialize)]
pub struct AddFileBody {
    path: String,
}

/// POST /api/v1/libraries/{id}/files (admin)
pub async fn add_file(
    State(state): State<AppState>,
    AdminUser(admin): AdminUser,
    UrlPath(library_id): UrlPath<i64>,
    Json(body): Json<AddFileBody>,
) -> Result<Response, ApiError> {
    let path = PathBuf::from(body.path);
    if !path.is_absolute() {
        return Err(ApiError::BadRequest(
            "Enter an absolute path to a file on the Cinema server.".into(),
        ));
    }

    let libraries = state.store.list_libraries().await?;
    let library = libraries
        .iter()
        .find(|library| library.id == library_id)
        .ok_or(ApiError::NotFound("library"))?;
    if library.kind == LibraryKind::Recordings {
        return Err(ApiError::BadRequest(
            "Use the DVR to add media to a Recordings library.".into(),
        ));
    }
    let path = containment::lexical(&path);
    let file = {
        let path = path.clone();
        tokio::task::spawn_blocking(move || inspect_admin_file(&libraries, library_id, &path))
            .await
            .map_err(|error| ApiError::Internal(format!("manual file validation: {error}")))??
    };

    let seed = ScanRequestV2Seed::admin_file(admin.id, file);
    seed.validate()
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    let request = ScanRequest {
        id: format!(
            "{ADMIN_FILE_REQUEST_PREFIX}{}",
            uuid::Uuid::new_v4().simple()
        ),
        library_id,
        path,
        ids: None,
        book: None,
        correlation_id: None,
        source: Some("cinema-web".into()),
    };
    submit_scan(
        &state,
        request,
        seed,
        Duration::from_secs(1),
        Some(library_id),
    )
    .await
}

fn inspect_admin_file(
    libraries: &[Library],
    library_id: i64,
    path: &Path,
) -> Result<ExpectedFile, ApiError> {
    let outside_library = || {
        ApiError::typed(
            StatusCode::UNPROCESSABLE_ENTITY,
            "path_outside_library",
            "Choose a file under a configured path for this library.",
        )
    };
    let (library, root) = containment::lexical_root(libraries, path).ok_or_else(outside_library)?;
    if library.id != library_id {
        return Err(outside_library());
    }
    let io_error = |error: std::io::Error| match error.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => ApiError::NotFound("file"),
        _ => ApiError::ServiceUnavailable(format!("Cinema cannot read this file: {error}")),
    };
    if containment::symlink_below_root(&root, path).map_err(io_error)? {
        return Err(ApiError::BadRequest(
            "Choose a file path without symbolic links below the library root.".into(),
        ));
    }
    let canonical = match containment::classify_path(libraries, path) {
        PathClass::Inside { canonical, .. } => canonical,
        PathClass::Outside { .. } => return Err(outside_library()),
        PathClass::Unreadable { error, .. } => {
            return Err(ApiError::ServiceUnavailable(format!(
                "Cinema cannot read this file: {error}"
            )))
        }
    };
    let metadata = std::fs::metadata(canonical).map_err(io_error)?;
    if !metadata.is_file() {
        return Err(ApiError::BadRequest(
            "Choose a single file inside the library.".into(),
        ));
    }
    Ok(ExpectedFile {
        path: path.to_string_lossy().into_owned(),
        bytes: i64::try_from(metadata.len()).unwrap_or(i64::MAX),
        mtime_ns: metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|elapsed| i64::try_from(elapsed.as_nanos()).ok())
            .unwrap_or_default(),
    })
}

/// GET /api/v1/libraries/{id}/files/requests/{request_id} (admin)
pub async fn add_file_status(
    State(state): State<AppState>,
    _: AdminUser,
    UrlPath((library_id, request_id)): UrlPath<(i64, String)>,
    Query(query): Query<RequestStatusQuery>,
) -> Result<Response, ApiError> {
    if !request_id.starts_with(ADMIN_FILE_REQUEST_PREFIX) {
        return Err(ApiError::NotFound("scan request"));
    }
    let wait = Duration::from_millis(query.wait_ms.unwrap_or_default().min(MAX_WAIT_MS));
    answer(&state, &request_id, wait, None, Some(library_id)).await
}

async fn submit_scan(
    state: &AppState,
    req: ScanRequest,
    seed: ScanRequestV2Seed,
    wait: Duration,
    manual_library: Option<i64>,
) -> Result<Response, ApiError> {
    let correlation_id = req.correlation_id.clone();
    // The sidecar is written in the admission transaction itself, so even a
    // worker that claims and finishes this request before the response is
    // built probes the expected files (contract v2 §5.1).
    let request_id = match state.jobs.request_scan_v2(req, seed).await {
        Ok(ScanAdmission::Admitted(id) | ScanAdmission::Replay(id)) => id,
        Err(TargetError::OutsideRoots { path, roots }) => return Err(outside_roots(&path, roots)),
        Err(TargetError::Unreadable { path, root, error }) => {
            return Ok(path_unreadable(&path, std::path::Path::new(&root), &error))
        }
        // Refused, not failed: the queue is full or the request is being
        // cancelled. 503 tells a caller like Monarr to retry later, where a
        // 500 would tell it plurx is broken.
        Err(error @ TargetError::Refused(_)) => {
            return Err(ApiError::ServiceUnavailable(error.to_string()))
        }
        Err(TargetError::Store(e)) => return Err(ApiError::from(e)),
    };
    answer(state, &request_id, wait, correlation_id, manual_library).await
}

/// The answer for one request: `200 scanned` with its result and per-file
/// report once it is done, `202 queued` while it is not (after waiting up to
/// `wait` for it), and the failure a finished request recorded.
async fn answer(
    state: &AppState,
    request_id: &str,
    wait: Duration,
    correlation_id: Option<String>,
    manual_library: Option<i64>,
) -> Result<Response, ApiError> {
    let record = if wait.is_zero() {
        state.jobs.scan_request(request_id).await
    } else {
        state.jobs.await_scan_request(request_id, wait).await
    };
    let record = record
        .filter(|record| manual_library.is_none_or(|id| record.library_id == id))
        .ok_or(ApiError::NotFound("scan request"))?;
    let correlation_id = record.correlation_id.clone().or(correlation_id);
    match record.status.as_str() {
        "done" => {
            let files = state
                .store
                .scan_request_v2(request_id)
                .await?
                .map(|row| row.files)
                .unwrap_or_default();
            let mut payload = serde_json::json!({
                "status": "scanned",
                "library_id": record.library_id,
                "request_id": record.request_id,
                "report": record.report,
                "items": record.items,
                "files": files,
                "correlation_id": correlation_id,
            });
            if let (Some(_), [PlacedReport::Placed { item_id, .. }]) =
                (manual_library, files.as_slice())
            {
                payload["item_id_text"] = serde_json::Value::String(item_id.to_string());
            }
            Ok((StatusCode::OK, Json(payload)).into_response())
        }
        // A finished failure answers with the request it is — the same
        // `request_id`, `status` and `error` the GET record carries — so a
        // replayed `request_key` returns its result (contract v2 §5.1) and
        // the caller can tell a transient root from any other failure.
        "failed" => {
            let error = record.error.unwrap_or_default();
            if error.starts_with(PATH_UNREADABLE) {
                // The share dropped between admission and the scan.
                return Ok(path_unreadable_for(
                    &record.path,
                    std::path::Path::new(""),
                    &error,
                    Some(&record.request_id),
                ));
            }
            let mut detail = serde_json::Map::new();
            detail.insert("status".into(), serde_json::json!("failed"));
            detail.insert("request_id".into(), serde_json::json!(record.request_id));
            detail.insert("error".into(), serde_json::json!(error));
            if let Some(correlation_id) = correlation_id {
                detail.insert("correlation_id".into(), serde_json::json!(correlation_id));
            }
            // A cancelled request is a failure with its own code, so a
            // replayed `request_key` answers it rather than `202 queued`
            // forever, and the caller advances to a new attempt.
            let (code, message) = if record.code == Some("cancelled") {
                ("cancelled", "the scan request was cancelled; see `error`")
            } else {
                ("scan_failed", "the scan request failed; see `error`")
            };
            Err(ApiError::TypedDetail {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                code,
                message: message.into(),
                detail,
            })
        }
        // Busy: queued rather than dropped. 202 with an id to poll, because
        // silently losing the request would leave a season half-indexed.
        _ => Ok((
            StatusCode::ACCEPTED,
            Json(serde_json::to_value(ScanAccepted {
                status: "queued",
                request_id: record.request_id,
                correlation_id,
            })?),
        )
            .into_response()),
    }
}

/// Optional contract features this build implements, advertised on the
/// connection-test answer.
pub const FEATURES: &[&str] = &["removed_paths", "probe_only", "offload"];

/// [`FEATURES`], and `"binge"` while this server sends binge plan state:
/// every node in the cluster advertises the binge capability (so whichever
/// holds the outbox lease builds `binge_sync` snapshots) and the Curator
/// webhook is set. A store error leaves `"binge"` out.
async fn features(state: &AppState) -> Vec<&'static str> {
    let mut features = FEATURES.to_vec();
    let ready = state.store.binge_cluster_ready().await.unwrap_or(false);
    let paired = matches!(
        state
            .store
            .get_setting_pair(
                plurx_core::store::keys::MONARR_URL,
                plurx_core::store::keys::MONARR_API_KEY,
            )
            .await,
        Ok((Some(url), Some(key))) if !url.is_empty() && !key.is_empty()
    );
    if ready && paired {
        features.push("binge");
    }
    features
}

/// The most paths one connection test may name.
pub const MAX_PROBE_PATHS: usize = 64;

/// `probe_paths`: which of the caller's library roots plurx can see. A path
/// is looked at only when it is a configured root or lexically under one —
/// a scan key must not become a way to `stat` arbitrary host paths.
async fn probe_paths(state: &AppState, probe: &[String]) -> Result<Response, ApiError> {
    if probe.is_empty() || probe.len() > MAX_PROBE_PATHS {
        return Err(ApiError::BadRequest(format!(
            "`probe_paths` must name 1..={MAX_PROBE_PATHS} paths"
        )));
    }
    let libraries = state.store.list_libraries().await?;
    let features = features(state).await;
    let probe = probe.to_vec();
    let answer = tokio::task::spawn_blocking(move || {
        let (mut visible, mut missing, mut outside) = (Vec::new(), Vec::new(), Vec::new());
        for raw in probe {
            let path = std::path::Path::new(&raw);
            let Some((_, root)) = path
                .is_absolute()
                .then(|| containment::lexical_root(&libraries, path))
                .flatten()
            else {
                outside.push(raw);
                continue;
            };
            // Resolving the path would follow a symlink beneath the root to
            // wherever it points before containment could refuse it: `lstat`
            // each component under the root first and never follow one.
            match containment::symlink_below_root(&root, path) {
                Ok(true) => {
                    outside.push(raw);
                    continue;
                }
                Ok(false) => {}
                Err(_) => {
                    missing.push(raw);
                    continue;
                }
            }
            match containment::classify_path(&libraries, path) {
                PathClass::Inside { .. } => visible.push(raw),
                PathClass::Unreadable { .. } => missing.push(raw),
                // A symlink out of its root.
                PathClass::Outside { .. } => outside.push(raw),
            }
        }
        serde_json::json!({
            // What this build understands beyond the base contract, so a
            // caller can tell before it sends a request shape that an older
            // plurx would mis-handle (contract amendment §5.3).
            "features": features,
            "roots": containment::configured_roots(&libraries),
            "visible": visible,
            "missing": missing,
            "outside_roots": outside,
        })
    })
    .await
    .map_err(|error| ApiError::Internal(format!("probe_paths: {error}")))?;
    Ok((StatusCode::OK, Json(answer)).into_response())
}

/// The error prefix a request failed by an unreadable root records.
const PATH_UNREADABLE: &str = "path_unreadable";

/// `422 path_outside_roots` — permanent. Self-explaining on purpose: a
/// path-mapping mistake between two containers is the likeliest cause by a
/// wide margin, and naming the roots turns a support conversation into a
/// glance. `error` and `roots` keep their old meaning for older callers.
fn outside_roots(path: &str, roots: Vec<String>) -> ApiError {
    ApiError::Unprocessable(serde_json::json!({
        "code": "path_outside_roots",
        "error": "path is not under any library root",
        "path": path,
        "roots": roots,
    }))
}

/// `503 path_unreadable` — transient: the path is under a library root that
/// cannot be read right now (an unmounted share, `ENOTCONN`, `EIO`), so the
/// same request succeeds once it is back.
fn path_unreadable(path: &str, root: &std::path::Path, error: &str) -> Response {
    path_unreadable_for(path, root, error, None)
}

/// [`path_unreadable`] for a request that was admitted and then failed: the
/// body also names it, as `status: failed` with its `request_id`.
fn path_unreadable_for(
    path: &str,
    root: &std::path::Path,
    error: &str,
    request_id: Option<&str>,
) -> Response {
    let mut body = serde_json::json!({
        "code": PATH_UNREADABLE,
        "error": format!("library root could not be read: {error}"),
        "path": path,
        "retry_after_s": PATH_UNREADABLE_RETRY_S,
    });
    if !root.as_os_str().is_empty() {
        body["root"] = serde_json::json!(root.display().to_string());
    }
    if let Some(request_id) = request_id {
        body["request_id"] = serde_json::json!(request_id);
        body["status"] = serde_json::json!("failed");
    }
    let mut response = (StatusCode::SERVICE_UNAVAILABLE, Json(body)).into_response();
    response.headers_mut().insert(
        axum::http::header::RETRY_AFTER,
        axum::http::HeaderValue::from(PATH_UNREADABLE_RETRY_S),
    );
    response
}

fn validate_book_hints(body: &BookMetadataBody) -> Result<BookHints, ApiError> {
    let medium = match body.medium.as_str() {
        "ebook" => plurx_core::domain::ItemKind::Book,
        "audiobook" => plurx_core::domain::ItemKind::Audiobook,
        _ => {
            return Err(ApiError::BadRequest(
                "`book.medium` must be `ebook` or `audiobook`".to_owned(),
            ))
        }
    };
    let text = |field: &str, value: &str, max: usize| -> Result<String, ApiError> {
        let value = value.trim();
        if value.is_empty() || value.len() > max || value.chars().any(char::is_control) {
            return Err(ApiError::BadRequest(format!(
                "`book.{field}` must be 1..={max} non-control UTF-8 bytes"
            )));
        }
        Ok(value.to_owned())
    };
    let id = |field: &str, value: &str| -> Result<String, ApiError> {
        let value = text(field, value, 256)?;
        if !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b":._-/".contains(&byte))
        {
            return Err(ApiError::BadRequest(format!(
                "`book.{field}` contains an unsupported identifier character"
            )));
        }
        Ok(value)
    };
    let cover_url = body
        .cover_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty());
    if cover_url.is_some_and(|url| {
        url.len() > 2_048 || plurx_core::metadata::book::allowed_curator_cover_url(url).is_none()
    }) {
        return Err(ApiError::BadRequest(
            "`book.cover_url` must be an Open Library HTTPS cover URL".to_owned(),
        ));
    }
    Ok(BookHints {
        title: body
            .title
            .as_deref()
            .map(|value| text("title", value, 512))
            .transpose()?,
        author: body
            .author
            .as_deref()
            .map(|value| text("author", value, 512))
            .transpose()?,
        medium,
        work_id: id("work_id", &body.work_id)?,
        edition_id: id("edition_id", &body.edition_id)?,
        cover_url: cover_url.map(str::to_owned),
    })
}

#[derive(Deserialize)]
pub struct RequestStatusQuery {
    wait_ms: Option<u64>,
}

/// GET /api/v1/scan/requests/{id} — scope `status:read` for any request, or
/// `scan:trigger` for a request this same key created (contract v2 §4.2).
/// A bounded wait returns the same durable receipt as an immediate read.
pub async fn request_status(
    State(state): State<AppState>,
    parts: Parts,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<RequestStatusQuery>,
) -> Result<Response, ApiError> {
    let mut parts = parts;
    let key = ScopedKey::require_any(
        &mut parts,
        &state,
        &[scopes::STATUS_READ, scopes::SCAN_TRIGGER],
    )
    .await?;
    if id.starts_with(ADMIN_FILE_REQUEST_PREFIX) {
        return Err(ApiError::Forbidden);
    }
    if !key.0.allows(scopes::STATUS_READ)
        && state.jobs.scan_request_creator(&id).await? != Some(key.0.key_hash)
    {
        // Another key's request, one from before keys were recorded, or no
        // such request: all 403 for a key without `status:read`, so a scan
        // key cannot probe which request ids exist (review #1407, 12).
        return Err(ApiError::Forbidden);
    }
    let mut record = state
        .jobs
        .scan_request(&id)
        .await
        .ok_or(ApiError::NotFound("scan request"))?;
    let wait = Duration::from_millis(query.wait_ms.unwrap_or_default().min(15_000));
    if !wait.is_zero() && matches!(record.status.as_str(), "queued" | "running") {
        record = state
            .jobs
            .await_scan_request(&id, wait)
            .await
            .ok_or(ApiError::NotFound("scan request"))?;
    }
    let mut response = Json(serde_json::to_value(record)?).into_response();
    if !wait.is_zero() {
        response
            .headers_mut()
            .insert("x-cinema-scan-wait", HeaderValue::from_static("1"));
    }
    Ok(response)
}
