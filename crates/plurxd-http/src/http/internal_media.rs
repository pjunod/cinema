//! Cluster-only media snapshots/offers and admin diagnostics.
//!
//! Internal routes accept only exact, short-lived voter signatures. The
//! `/api/v1` routes are separate admin views; neither surface starts work.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderName, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use tokio::io::AsyncReadExt;

use super::error::ApiError;
use super::extract::AdminUser;
use super::peer_transport::exact_auth_from_headers;
use crate::media_pool::{
    local_offer, local_snapshot, MediaDirectoryDiagnostics, MediaOfferRequest, MediaPoolAppHooks,
    MediaPoolDeps, PlacementDiagnostics, OFFERS_PATH, SNAPSHOT_PATH,
};
use crate::media_sessions::MEDIA_BODY_READ_BUFFER;
use crate::state::AppState;

/// The http-backed hooks: stateless forwards to the http functions.
pub(crate) struct MediaPoolHttpHooks;

#[async_trait::async_trait]
impl MediaPoolAppHooks for MediaPoolHttpHooks {
    async fn peer_catalog_plan(
        &self,
        applied: &plurx_core::store::AppliedView,
        file_id: i64,
        expected: &crate::media_pool::PlanningBinding,
    ) -> Result<crate::transcode::start_plan::StartPlan, crate::media_pool::CatalogCause> {
        super::hls::start_plan::peer_catalog_plan(applied, file_id, expected).await
    }

    fn source_read_job_occupancy(&self) -> (usize, usize) {
        super::shared_source_playback::source_read_job_occupancy()
    }
}

impl From<&AppState> for MediaPoolDeps {
    fn from(state: &AppState) -> Self {
        Self {
            store: Arc::clone(&state.store),
            applied: state.applied.clone(),
            cluster: state.cluster.clone(),
            transcode: Arc::clone(&state.transcode),
            resource_runtime: state.resource_runtime.clone(),
            availability: Arc::clone(&state.availability),
            media_pool: Arc::clone(&state.media_pool),
            node_id: state.node_id.clone(),
            build_label: crate::version::BUILD,
            app: &MediaPoolHttpHooks,
        }
    }
}

impl crate::media_pool::QualityCatalogServices for AppState {
    fn quality_store(&self) -> &Arc<dyn plurx_core::store::Store> {
        &self.store
    }
    fn quality_transcode(&self) -> &Arc<crate::transcode::TranscodeManager> {
        &self.transcode
    }
    fn quality_node_id(&self) -> &str {
        &self.node_id
    }
    fn quality_maintenance_active(&self) -> bool {
        self.cluster.maintenance_active()
    }
    fn quality_serving(&self) -> crate::serving_fence::ServingAuthority {
        self.cluster.authority()
    }
    fn quality_applied(&self) -> Option<&plurx_core::store::AppliedView> {
        Some(&self.applied)
    }
    fn quality_app(&self) -> &dyn MediaPoolAppHooks {
        &MediaPoolHttpHooks
    }
}

/// Authenticated peers are still fallible. Bound verified descriptor streams
/// to four concurrent responses so a buggy voter cannot accumulate open files
/// or queued response bodies.
static FRAGMENT_INDEX_READS: std::sync::LazyLock<std::sync::Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| std::sync::Arc::new(tokio::sync::Semaphore::new(4)));
static FRAGMENT_INDEX_PEER_READS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<tokio::sync::Semaphore>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Soundtrack proofs have their own budget, so a burst of starts cannot turn
/// away an index read.
static SOUNDTRACK_PACKET_READS: std::sync::LazyLock<std::sync::Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| std::sync::Arc::new(tokio::sync::Semaphore::new(4)));

/// Subtitle-source responses have their own bounded read budget. A permit is
/// held until the peer drains or drops the response, including after the
/// handler has returned.
static SUBTITLE_SOURCE_READS: std::sync::LazyLock<std::sync::Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| std::sync::Arc::new(tokio::sync::Semaphore::new(4)));
static SUBTITLE_SOURCE_PEER_READS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<tokio::sync::Semaphore>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// The permits live in the response stream, not the request handler. A slow
/// or non-reading peer therefore occupies both budgets until EOF or body drop.
struct FragmentIndexStream<S> {
    inner: S,
    _global_permit: tokio::sync::OwnedSemaphorePermit,
    _peer_permit: tokio::sync::OwnedSemaphorePermit,
    subtitle_bytes: bool,
}

impl<S, E> Stream for FragmentIndexStream<S>
where
    S: Stream<Item = Result<Bytes, E>> + Unpin,
{
    type Item = Result<Bytes, E>;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match Pin::new(&mut self.inner).poll_next(context) {
            Poll::Ready(Some(Ok(bytes))) => {
                if self.subtitle_bytes {
                    crate::telemetry::record_subtitle_source(
                        crate::telemetry::SubtitleSourceMetric::HydrationServedBytes(
                            bytes.len() as u64
                        ),
                    );
                }
                Poll::Ready(Some(Ok(bytes)))
            }
            other => other,
        }
    }
}

pub(crate) async fn snapshot(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<
    (
        [(HeaderName, &'static str); 1],
        Json<crate::media_pool::MediaNodeSnapshot>,
    ),
    StatusCode,
> {
    authorize(&state, &headers, "GET", SNAPSHOT_PATH, &[]).await?;
    Ok(advertised_snapshot(&state).await)
}

/// The authenticated peer answer. The advertised quote is identity and
/// readiness only (`local_snapshot` withholds it while not accepting, not
/// ready or in maintenance). The origin's remaining create budget reaches
/// this worker only through the causal Register/Grant exchange, checked under
/// strict cluster policy.
async fn advertised_snapshot(
    state: &AppState,
) -> (
    [(HeaderName, &'static str); 1],
    Json<crate::media_pool::MediaNodeSnapshot>,
) {
    (
        private_no_store_headers(),
        Json(local_snapshot(&crate::media_pool::MediaPoolDeps::from(state)).await),
    )
}

fn private_no_store_headers() -> [(HeaderName, &'static str); 1] {
    [(header::CACHE_CONTROL, "private, no-store")]
}

/// A finished soundtrack packet proof from this node's cache. A node without
/// it says so before the request takes a read permit.
pub(crate) async fn soundtrack_packets(
    State(state): State<AppState>,
    AxumPath(demand): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    use crate::copy_analysis::packet_peers;
    let path = packet_peers::peer_path(&demand);
    authorize(&state, &headers, "GET", &path, &[]).await?;
    if packet_peers::peer_route_key(&path).is_none()
        || !packet_peers::holds(&state.runtime_cache_dir, &demand).await
    {
        return Err(StatusCode::NOT_FOUND);
    }
    let permit = std::sync::Arc::clone(&SOUNDTRACK_PACKET_READS)
        .try_acquire_owned()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let body = packet_peers::answer(&state.runtime_cache_dir, &demand)
        .await
        .ok_or(StatusCode::NOT_FOUND)?;
    let length = body.len();
    // The permit bounds the bodies held in memory, so it leaves with this one.
    let body = futures_util::stream::iter([Bytes::from(body)]).map(move |bytes| {
        let _held = &permit;
        Ok::<_, std::io::Error>(bytes)
    });
    Ok((
        [
            (header::CACHE_CONTROL, "private, no-store".to_owned()),
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (header::CONTENT_LENGTH, length.to_string()),
        ],
        Body::from_stream(body),
    )
        .into_response())
}

pub(crate) async fn fragment_index(
    State(state): State<AppState>,
    AxumPath(cache_key): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let path = format!(
        "{}{}",
        crate::fragment_index_cluster::PEER_PATH_PREFIX,
        cache_key
    );
    let peer_id = authorize(&state, &headers, "GET", &path, &[]).await?;
    let read_permit = std::sync::Arc::clone(&FRAGMENT_INDEX_READS)
        .try_acquire_owned()
        .map_err(|_| {
            tracing::warn!(cache_key, "throttling concurrent peer fragment-index reads");
            StatusCode::TOO_MANY_REQUESTS
        })?;
    let peer_reads = FRAGMENT_INDEX_PEER_READS
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .entry(peer_id.clone())
        .or_insert_with(|| std::sync::Arc::new(tokio::sync::Semaphore::new(2)))
        .clone();
    let peer_permit = peer_reads.try_acquire_owned().map_err(|_| {
        tracing::warn!(
            cache_key,
            peer_id,
            "throttling one peer's fragment-index reads"
        );
        StatusCode::TOO_MANY_REQUESTS
    })?;
    let artifact = state
        .store
        .cluster_fragment_index_artifact(&cache_key)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::NOT_FOUND)?;
    let root = crate::fragment_index_cluster::cache_root(&state.runtime_cache_dir);
    // A copy being evicted is busy, not corrupt: the corrupt arm below would
    // delete good bytes and this node's holder row.
    let pin = crate::fragment_index_cluster::cache_path(&root, &cache_key)
        .map(|path| crate::playback_cache::pin(&path))
        .transpose()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    match crate::fragment_index_cluster::open_verified_local_blob(&root, &artifact).await {
        Ok(Some(file)) => {
            let stream = FragmentIndexStream {
                inner: tokio_util::io::ReaderStream::with_capacity(file, MEDIA_BODY_READ_BUFFER),
                _global_permit: read_permit,
                _peer_permit: peer_permit,
                subtitle_bytes: false,
            };
            let mut response = Body::from_stream(stream).into_response();
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                "private, no-store".parse().expect("static cache control"),
            );
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                "application/octet-stream"
                    .parse()
                    .expect("static content type"),
            );
            response.headers_mut().insert(
                header::CONTENT_LENGTH,
                artifact
                    .bytes
                    .to_string()
                    .parse()
                    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?,
            );
            Ok(response)
        }
        Ok(None) => {
            // Best-effort: the endpoint already refuses the missing object;
            // catalogue reconciliation can remove the stale location later.
            crate::store_result::observe(
                crate::store_result::Operation::ForgetMissingInternalIndex,
                crate::store_result::Discard::BestEffort,
                state
                    .store
                    .forget_cluster_fragment_index_location(&cache_key, &state.node_id)
                    .await,
            );
            Err(StatusCode::NOT_FOUND)
        }
        Err(error) => {
            tracing::warn!(cache_key, %error, "refusing a corrupt fragment-index blob");
            // Removal refuses a pinned file, this request's own pin included.
            drop(pin);
            crate::fragment_index_cluster::remove_local_blob(&root, &cache_key).await;
            // Best-effort: the corrupt object was removed and cannot be
            // served; catalogue reconciliation retries stale-row cleanup.
            crate::store_result::observe(
                crate::store_result::Operation::ForgetCorruptInternalIndex,
                crate::store_result::Discard::BestEffort,
                state
                    .store
                    .forget_cluster_fragment_index_location(&cache_key, &state.node_id)
                    .await,
            );
            Err(StatusCode::NOT_FOUND)
        }
    }
}

/// Serve the variant a readable v3 copy-index head points at, when this node
/// holds it. The same peer authentication, global and per-peer read permits
/// and size bound as the v2 read above; the descriptor streamed is the one
/// verified against the variant row. A quarantined, superseded or unknown
/// variant is a plain 404. Only "this node lacks these bytes" is answered
/// with [`crate::copy_index_v3::ABSENT_BODY`], which lets the asking peer
/// retire this node's row. This route opens no source.
pub(crate) async fn copy_index_v3(
    State(state): State<AppState>,
    AxumPath((source_key, blob_sha256)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let path = crate::copy_index_v3::peer_path(&source_key, &blob_sha256);
    let peer_id = authorize(&state, &headers, "GET", &path, &[]).await?;
    if crate::copy_index_v3::peer_route_key(&path).is_none() {
        return Err(StatusCode::NOT_FOUND);
    }
    let read_permit = std::sync::Arc::clone(&FRAGMENT_INDEX_READS)
        .try_acquire_owned()
        .map_err(|_| {
            tracing::warn!(blob_sha256, "throttling concurrent peer copy-index reads");
            StatusCode::TOO_MANY_REQUESTS
        })?;
    let peer_reads = FRAGMENT_INDEX_PEER_READS
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .entry(peer_id.clone())
        .or_insert_with(|| std::sync::Arc::new(tokio::sync::Semaphore::new(2)))
        .clone();
    let peer_permit = peer_reads.try_acquire_owned().map_err(|_| {
        tracing::warn!(
            blob_sha256,
            peer_id,
            "throttling one peer's copy-index reads"
        );
        StatusCode::TOO_MANY_REQUESTS
    })?;
    // One primary-key read: the head, its variant row, and whether this node
    // is a recorded holder.
    let variant = state
        .store
        .copy_index_v3_variant(&source_key, &state.node_id)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::NOT_FOUND)?;
    let artifact = variant
        .readable()
        .filter(|artifact| artifact.blob_sha256 == blob_sha256)
        .ok_or(StatusCode::NOT_FOUND)?;
    let root = crate::copy_analysis::v3_root(&state.runtime_cache_dir);
    let blob_path = crate::copy_analysis::v3_blob_path(&root, &artifact.blob_sha256)
        .ok_or(StatusCode::NOT_FOUND)?;
    let opened = crate::fragment_index_cluster::open_verified_blob_at(
        &blob_path,
        artifact.bytes,
        &artifact.blob_sha256,
    )
    .await;
    match opened {
        Ok(Some(file)) => {
            let stream = FragmentIndexStream {
                inner: tokio_util::io::ReaderStream::with_capacity(file, MEDIA_BODY_READ_BUFFER),
                _global_permit: read_permit,
                _peer_permit: peer_permit,
                subtitle_bytes: false,
            };
            let mut response = Body::from_stream(stream).into_response();
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                "private, no-store".parse().expect("static cache control"),
            );
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                "application/octet-stream"
                    .parse()
                    .expect("static content type"),
            );
            response.headers_mut().insert(
                header::CONTENT_LENGTH,
                artifact
                    .bytes
                    .to_string()
                    .parse()
                    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?,
            );
            Ok(response)
        }
        Ok(None) => {
            if variant.held {
                // Best-effort: the asking peer retires this row as well, on
                // the positive answer below.
                crate::store_result::observe(
                    crate::store_result::Operation::ForgetMissingInternalIndex,
                    crate::store_result::Discard::BestEffort,
                    state
                        .store
                        .forget_copy_index_v3_location(
                            &artifact.contract_key,
                            &artifact.blob_sha256,
                            &state.node_id,
                        )
                        .await,
                );
            }
            Ok((
                StatusCode::NOT_FOUND,
                private_no_store_headers(),
                crate::copy_index_v3::ABSENT_BODY,
            )
                .into_response())
        }
        Err(error) => {
            // An open or read failure says nothing certain about the bytes,
            // so nothing is deleted and no row is retired here. This node's
            // own planning removes a blob it has read in full and found
            // different.
            tracing::warn!(blob_sha256, %error, "copy-index blob could not be verified for a peer");
            Err(StatusCode::SERVICE_UNAVAILABLE)
        }
    }
}

const SUBTITLE_SOURCE_PATH_PREFIX: &str = "/internal/media/subtitle-source/";

/// Serve only a representation named by this node's manifest. The source
/// video is never opened on this route; a missing or corrupt stored object
/// is a 404 so the requester can try another published holder.
pub(crate) async fn subtitle_source(
    State(state): State<AppState>,
    AxumPath((file_id, ordinal, format)): AxumPath<(i64, i64, String)>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    if file_id <= 0 || ordinal < 0 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let format = parse_subtitle_format(&format).ok_or(StatusCode::NOT_FOUND)?;
    let path = format!(
        "{SUBTITLE_SOURCE_PATH_PREFIX}{file_id}/{ordinal}/{}",
        format_name(format)
    );
    let peer_id = authorize(&state, &headers, "GET", &path, &[]).await?;
    serve_subtitle_source(&state, file_id, ordinal, format, peer_id).await
}

async fn serve_subtitle_source(
    state: &AppState,
    file_id: i64,
    ordinal: i64,
    format: crate::subtitle_source::RepresentationFormat,
    peer_id: String,
) -> Result<Response, StatusCode> {
    if !subtitle_cluster_source_enabled(&state.applied).await {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let read_permit = std::sync::Arc::clone(&SUBTITLE_SOURCE_READS)
        .try_acquire_owned()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let peer_reads = SUBTITLE_SOURCE_PEER_READS
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .entry(peer_id)
        .or_insert_with(|| std::sync::Arc::new(tokio::sync::Semaphore::new(2)))
        .clone();
    let peer_permit = peer_reads
        .try_acquire_owned()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let root = crate::subtitle_source::store_root(&state.runtime_cache_dir);
    let (file, bytes) =
        crate::subtitle_source::open_verified_for_peer(&root, file_id, ordinal, format)
            .await
            .ok_or(StatusCode::NOT_FOUND)?;
    let stream = FragmentIndexStream {
        inner: tokio_util::io::ReaderStream::with_capacity(
            file.take(bytes),
            MEDIA_BODY_READ_BUFFER,
        ),
        _global_permit: read_permit,
        _peer_permit: peer_permit,
        subtitle_bytes: true,
    };
    let mut response = Body::from_stream(stream).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        "private, no-store".parse().expect("static cache control"),
    );
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        "application/octet-stream"
            .parse()
            .expect("static content type"),
    );
    response.headers_mut().insert(
        header::CONTENT_LENGTH,
        bytes
            .to_string()
            .parse()
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?,
    );
    Ok(response)
}

async fn subtitle_cluster_source_enabled(applied: &plurx_core::store::AppliedView) -> bool {
    applied
        .setting(plurx_core::store::keys::SUBTITLE_CLUSTER_SOURCES)
        .await
        .ok()
        .is_some_and(|value| plurx_core::store::stored_switch(value.as_deref(), false))
}

fn parse_subtitle_format(value: &str) -> Option<crate::subtitle_source::RepresentationFormat> {
    use crate::subtitle_source::RepresentationFormat;
    match value {
        "sup" => Some(RepresentationFormat::Sup),
        "webvtt" => Some(RepresentationFormat::Webvtt),
        "matroska" => Some(RepresentationFormat::Matroska),
        _ => None,
    }
}

fn format_name(format: crate::subtitle_source::RepresentationFormat) -> &'static str {
    use crate::subtitle_source::RepresentationFormat;
    match format {
        RepresentationFormat::Sup => "sup",
        RepresentationFormat::Webvtt => "webvtt",
        RepresentationFormat::Matroska => "matroska",
    }
}

static QUALITY_CATALOG_READS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

pub(crate) async fn quality_candidates_v2(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    authorize(
        &state,
        &headers,
        "POST",
        crate::media_pool::QUALITY_CANDIDATES_V2_PATH,
        &body,
    )
    .await?;
    let request: crate::media_pool::BudgetedCatalogRequest =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    if request.budget_ms == 0 {
        return Ok((
            private_no_store_headers(),
            Json(crate::media_pool::QualityCatalogResult::unavailable(
                crate::media_pool::CatalogCause::PeerDeadline,
            )),
        )
            .into_response());
    }
    let _permit = QUALITY_CATALOG_READS
        .try_acquire()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let deadline = tokio::time::Instant::now()
        + std::time::Duration::from_millis(u64::from(request.budget_ms).min(1500));
    // A request at the sender's binding reads this node's view, and
    // Authority once when the view holds another binding (D3d); a sender
    // with no binding (a legacy ingress) is answered from quorum, as before.
    let source = match request.expected_binding.as_ref() {
        Some(expected) => crate::media_pool::CatalogSource::PeerView(expected),
        None => crate::media_pool::CatalogSource::Quorum(None),
    };
    let result =
        crate::media_pool::local_quality_catalog(&state, &request.request, deadline, source).await;
    let mut response = (private_no_store_headers(), Json(result)).into_response();
    if !request.request.is_valid() {
        *response.status_mut() = StatusCode::BAD_REQUEST;
    }
    Ok(response)
}

pub(crate) async fn quality_candidates(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<
    (
        [(HeaderName, &'static str); 1],
        Json<Vec<crate::media_pool::WorkerQualityCandidate>>,
    ),
    StatusCode,
> {
    authorize(
        &state,
        &headers,
        "POST",
        crate::media_pool::QUALITY_CANDIDATES_PATH,
        &body,
    )
    .await?;
    let request = serde_json::from_slice::<crate::media_pool::QualityCatalogRequest>(&body)
        .ok()
        .filter(crate::media_pool::QualityCatalogRequest::is_valid)
        .ok_or(StatusCode::BAD_REQUEST)?;
    let _permit = QUALITY_CATALOG_READS
        .try_acquire()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let result = crate::media_pool::local_quality_catalog(
        &state,
        &request,
        tokio::time::Instant::now() + crate::media_pool::QUALITY_CATALOG_DEADLINE,
        crate::media_pool::CatalogSource::Quorum(None),
    )
    .await;
    if !result.complete {
        return Err(StatusCode::GATEWAY_TIMEOUT);
    }
    let mut candidates = result.candidates;
    for candidate in &mut candidates {
        candidate.binding = None;
        candidate.partial = false;
        candidate.dispatch_supported = false;
    }

    Ok((private_no_store_headers(), Json(candidates)))
}

pub(crate) async fn offers(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    authorize(&state, &headers, "POST", OFFERS_PATH, &body).await?;
    let request = serde_json::from_slice::<MediaOfferRequest>(&body)
        .ok()
        .filter(MediaOfferRequest::is_valid)
        .ok_or(StatusCode::BAD_REQUEST)?;
    let mut offer = local_offer(&crate::media_pool::MediaPoolDeps::from(&state), &request).await;
    if offer.finite_service.is_some()
        || offer.initial_hardware_vod
        || offer.whole_planner_quote.is_some()
    {
        let body = serde_json::to_vec(&offer).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        if let Ok(signed) = signed_peer_json(&state, &headers, OFFERS_PATH, body) {
            return Ok(signed);
        }
        offer.finite_service = None;
        offer.initial_hardware_vod = false;
        offer.whole_planner_quote = None;
    }
    Ok(Json(offer).into_response())
}

pub(crate) async fn shared_cache_canary(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    authorize(
        &state,
        &headers,
        "POST",
        crate::shared_cache::CANARY_PATH,
        &body,
    )
    .await?;
    let request = serde_json::from_slice::<crate::shared_cache::CanaryRequest>(&body)
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    // A refusal stays `409` for older askers; its typed body tells a newer
    // asker whether it is evidence of a different mount or no evidence.
    Ok(match state.shared_cache.answer_canary(&request).await {
        Ok(response) => Json(response).into_response(),
        Err(refusal) => (
            StatusCode::CONFLICT,
            Json(crate::shared_cache::CanaryRefusal { refusal }),
        )
            .into_response(),
    })
}

/// At most two playback ranges execute on a node. HTTP cancellation or the
/// worker deadline drops the job-owned FFmpeg and its private temporary file.
pub(crate) async fn subtitle_range(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    let peer = authorize(
        &state,
        &headers,
        "POST",
        crate::subtitle_ranges::PATH,
        &body,
    )
    .await?;
    if !state.transcode.pretranscode_worker_idle() {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    static WORKERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    static PEERS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::LazyLock::new(Default::default);
    let _permit = WORKERS
        .try_acquire()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    struct PeerClaim(String);
    impl Drop for PeerClaim {
        fn drop(&mut self) {
            PEERS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&self.0);
        }
    }
    if !PEERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(peer.clone())
    {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    let _peer_claim = PeerClaim(peer);
    let request = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    // Serving a peer's range is spare-capacity work: each ffmpeg step takes
    // one companion thread, refused while a viewer here waits, and held until
    // that child is reaped; the source open and fence checks take none. A
    // refusal is the same 429 as a busy worker, and the peer extracts its own
    // window instead.
    let admission = crate::subtitle_source::FlightAdmission::new(
        state.transcode.admissions(),
        std::sync::Arc::clone(&state.store),
    );
    let answer = tokio::time::timeout(
        crate::subtitle_ranges::WORK_BUDGET,
        plurxd_media_core::subtitles::with_companion_steps(
            admission,
            SUBTITLE_RANGE_CPU_WAIT,
            crate::subtitle_ranges::execute(
                state.store.as_ref(),
                &state.node_id,
                &state.subs_dir,
                request,
            ),
        ),
    )
    .await
    .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
    .map_err(|error| {
        if plurxd_media_core::subtitles::is_sidecar_pending_error(&error) {
            return StatusCode::TOO_MANY_REQUESTS;
        }
        tracing::debug!(%error, "subtitle peer range refused");
        StatusCode::CONFLICT
    })?;
    let body = serde_json::to_vec(&answer).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    signed_peer_json(&state, &headers, crate::subtitle_ranges::PATH, body)
}

/// How long each ffmpeg step of a peer's subtitle range request waits for a
/// CPU thread here.
const SUBTITLE_RANGE_CPU_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

fn signed_peer_json(
    state: &AppState,
    headers: &HeaderMap,
    path: &str,
    body: Vec<u8>,
) -> Result<Response, StatusCode> {
    let auth = exact_auth_from_headers(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let payload = super::peer_transport::signed_response_payload(StatusCode::OK.as_u16(), &body);
    let signature = state
        .cluster
        .authentication()
        .sign_exact_response(&auth.node_id, &auth.nonce, path, &payload)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(super::peer_transport::RESPONSE_SIGNATURE_HEADER, signature)
        .body(Body::from(body))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

pub(crate) async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    method: &str,
    path: &str,
    body: &[u8],
) -> Result<String, StatusCode> {
    let auth = exact_auth_from_headers(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let node_id = auth.node_id.clone();
    if state
        .cluster
        .authentication()
        .authorize_exact_request(&auth, method, path, body)
        .await
        .unwrap_or(false)
    {
        Ok(node_id)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

/// [`authorize`] for one of many reads in a row, such as the objects of a
/// rendition. The exact-request class verifies 64 proofs a second for the
/// whole node, mutations included, so a copy of small objects both met that
/// limit and spent everyone else's. Idempotent reads have their own budget.
pub(crate) async fn authorize_read(
    state: &AppState,
    headers: &HeaderMap,
    path: &str,
) -> Result<String, StatusCode> {
    let auth = exact_auth_from_headers(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    if state
        .cluster
        .authentication()
        .authorize_read_request(&auth, "GET", path, &[])
        .await
        .unwrap_or(false)
    {
        Ok(auth.node_id)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

pub(crate) async fn directory(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Json<MediaDirectoryDiagnostics> {
    Json(
        state
            .media_pool
            .diagnostics(&crate::media_pool::MediaPoolDeps::from(&state))
            .await,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DiagnosticOfferRequest {
    file_id: i64,
    target_height: i64,
    #[serde(default)]
    start_millis: i64,
    #[serde(default)]
    audio_index: Option<i64>,
    #[serde(default)]
    subtitle_index: Option<i64>,
    #[serde(default)]
    hdr10: bool,
}

pub(crate) async fn diagnostic_offers(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(input): Json<DiagnosticOfferRequest>,
) -> Result<Json<PlacementDiagnostics>, ApiError> {
    if input.file_id <= 0
        || !(crate::transcode::MIN_HEIGHT..=crate::transcode::MAX_HEIGHT)
            .contains(&input.target_height)
        || input.start_millis < 0
        || input.audio_index.is_some_and(|index| index < 0)
        || input.subtitle_index.is_some_and(|index| index < 0)
    {
        return Err(ApiError::BadRequest(
            "invalid media-offer diagnostic request".to_owned(),
        ));
    }
    let file = state
        .store
        .get_file(input.file_id)
        .await?
        .ok_or(ApiError::NotFound("file"))?;
    let request = MediaOfferRequest::new(
        &file,
        input.target_height,
        input.start_millis,
        input.audio_index,
        input.subtitle_index,
        input.hdr10,
        false,
    )
    .map_err(|reason| ApiError::BadRequest(reason.to_owned()))?;
    Ok(Json(
        state
            .media_pool
            .offers(&crate::media_pool::MediaPoolDeps::from(&state), request)
            .await,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subtitle_source::{self as source, RepresentationFormat};

    fn peer_fixture(bytes: &[u8]) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let base = crate::test_tempdir().expect("store fixture");
        let root = base.path().join(source::STORE_DIR);
        let track = source::testing::kept(&source::file_dir(&root, 7), 2, bytes);
        let artifact = source::file_dir(&root, 7).join(track.file.as_deref().expect("stored name"));
        let stamp = source::SourceStamp {
            size: 1,
            mtime: 2,
            dev: None,
            ino: None,
        };
        source::testing::write_manifest(&root, 7, stamp, vec![track]);
        (base, root, artifact)
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn peer_snapshot_advertises_the_local_adaptive_quote_unchanged() {
        // A real custody runtime opened by the production startup path, on a
        // real selected singleton Store: the peer answer must carry exactly
        // the quote this node computes, and nothing else may strip it.
        let base = crate::test_tempdir().expect("fixture root");
        let mut config = crate::owned_cluster_config(&base.path().join("database"));
        crate::canonicalize_storage_roots(&mut config).expect("storage preflight");
        let mut selected = crate::sharing_fixture_clock::select_applied_singleton(&config)
            .await
            .expect("actual selected local voter");
        let runtime =
            crate::resource_runtime::open_cluster_fixture_before_cleanup(&mut selected, &config)
                .await
                .expect("production custody startup")
                .expect("Linux custody runtime");
        let mut state = crate::http::internal_media_sessions::output_capture_test_state();
        state.resource_runtime = Some(std::sync::Arc::clone(&runtime));
        let local = local_snapshot(&crate::media_pool::MediaPoolDeps::from(&state))
            .await
            .adaptive_worker_quote
            .expect("a ready, accepting node quotes its custody owner");
        assert_eq!(local.owner_id, runtime.owner().owner_id);
        let (headers, Json(advertised)) = advertised_snapshot(&state).await;
        assert_eq!(headers, private_no_store_headers());
        assert_eq!(advertised.build, crate::version::BUILD);
        assert_eq!(advertised.adaptive_worker_quote, Some(local));
        // The same handler still refuses an unauthenticated caller.
        assert_eq!(
            snapshot(State(state.clone()), HeaderMap::new()).await.err(),
            Some(StatusCode::UNAUTHORIZED)
        );
        drop(state);
        drop(selected);
    }

    #[test]
    fn successful_snapshots_are_private_and_never_cacheable() {
        assert_eq!(
            private_no_store_headers(),
            [(header::CACHE_CONTROL, "private, no-store")]
        );
    }

    #[tokio::test]
    async fn fragment_index_stream_holds_budgets_until_body_drop() {
        let global = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let peer = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let stream = FragmentIndexStream {
            inner: futures_util::stream::pending::<Result<Bytes, std::io::Error>>(),
            _global_permit: std::sync::Arc::clone(&global)
                .try_acquire_owned()
                .expect("global permit"),
            _peer_permit: std::sync::Arc::clone(&peer)
                .try_acquire_owned()
                .expect("peer permit"),
            subtitle_bytes: false,
        };
        let body = Body::from_stream(stream);
        assert!(std::sync::Arc::clone(&global).try_acquire_owned().is_err());
        assert!(std::sync::Arc::clone(&peer).try_acquire_owned().is_err());
        drop(body);
        assert!(std::sync::Arc::clone(&global).try_acquire_owned().is_ok());
        assert!(std::sync::Arc::clone(&peer).try_acquire_owned().is_ok());
    }

    #[tokio::test]
    async fn household_bearers_never_authorize_internal_media_routes() {
        let (_, state) = crate::http::tests::test_app_with_state();
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            "Bearer household-token"
                .parse()
                .expect("static authorization header"),
        );
        assert_eq!(
            snapshot(State(state.clone()), headers.clone())
                .await
                .expect_err("household bearer must not authorize a media snapshot"),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            soundtrack_packets(
                State(state.clone()),
                AxumPath("a".repeat(64)),
                headers.clone()
            )
            .await
            .expect_err("household bearer must not read a soundtrack proof"),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            offers(State(state), headers, Bytes::from_static(b"{}"))
                .await
                .expect_err("household bearer must not authorize a media offer"),
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn quality_catalog_refuses_unsigned_inspection_before_source_access() {
        let (_, state) = crate::http::tests::test_app_with_state();
        let error = quality_candidates(State(state), HeaderMap::new(), Bytes::from_static(b"{}"))
            .await
            .expect_err("unsigned catalog inspection");
        assert_eq!(error, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn subtitle_range_rejects_unsigned_work_before_reading_file() {
        let (_, state) = crate::http::tests::test_app_with_state();
        let error = subtitle_range(State(state), HeaderMap::new(), Bytes::from_static(b"{}"))
            .await
            .expect_err("unsigned range work");
        assert_eq!(error, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn handler_refuses_with_switch_off() {
        let (_, state) = crate::http::tests::test_app_with_state();
        assert_eq!(
            serve_subtitle_source(&state, 7, 2, RepresentationFormat::Sup, "peer".into())
                .await
                .expect_err("off switch refuses the response"),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[tokio::test]
    async fn subtitle_peer_body_keeps_its_disk_pin_until_the_response_is_dropped() {
        use futures_util::StreamExt;
        let (base, root, _) = peer_fixture(b"subtitle bytes remain allocated");
        let catalog =
            std::sync::Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("catalog"));
        let budget =
            crate::playback_cache::authority_budget_fixture(catalog, vec![base.path().to_owned()]);
        budget.configure_for_test(u64::MAX);
        let (reader, bytes) =
            source::open_verified_for_peer(&root, 7, 2, RepresentationFormat::Sup)
                .await
                .expect("verified peer reader");
        let directory = source::file_dir(&root, 7);
        assert!(
            crate::playback_cache::begin_eviction(&directory).is_err(),
            "the API returns an owned reader lease"
        );
        let body = Body::from_stream(tokio_util::io::ReaderStream::with_capacity(
            reader.take(bytes),
            1,
        ));
        let mut stream = body.into_data_stream();
        assert_eq!(
            stream
                .next()
                .await
                .expect("first chunk")
                .expect("read")
                .len(),
            1
        );
        assert!(
            crate::playback_cache::begin_eviction(&directory).is_err(),
            "partial response retains its artifact"
        );
        drop(stream);
        assert!(
            crate::playback_cache::begin_eviction(&directory).is_ok(),
            "body cancellation closes the reader and releases its pin"
        );
    }

    #[tokio::test]
    async fn subtitle_source_body_cap_enforced() {
        let (_base, root, artifact) = peer_fixture(b"subtitle");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(artifact)
            .expect("stored artifact");
        file.set_len(source::MAX_TRACK_BYTES + 1)
            .expect("sparse over-cap artifact");
        assert!(
            source::open_verified_for_peer(&root, 7, 2, RepresentationFormat::Sup)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn missing_or_corrupt_artifact_is_not_served() {
        let (_base, root, artifact) = peer_fixture(b"subtitle");
        std::fs::write(&artifact, b"changed!").expect("corrupt artifact");
        assert!(
            source::open_verified_for_peer(&root, 7, 2, RepresentationFormat::Sup)
                .await
                .is_none()
        );
        std::fs::remove_file(artifact).expect("remove artifact");
        assert!(
            source::open_verified_for_peer(&root, 7, 2, RepresentationFormat::Sup)
                .await
                .is_none()
        );
    }
}
