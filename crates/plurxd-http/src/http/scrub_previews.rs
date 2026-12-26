//! Scrub previews over HTTP: the manifest that maps a position to a tile, and
//! the sheets the tiles are on. See `docs/server/SCRUB-PREVIEWS.md`.
//!
//! Neither route makes a picture. They read this node's set, else ask the
//! other nodes for theirs and pass the answer through without keeping it, else
//! say there is nothing. For a file a viewer opened without a complete set, one
//! node is found to make it: one that is free, else this one, beside playback.
//! It moves to the front of that node's sweep, and nobody waits for it.
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::StreamExt;
use plurx_core::domain::MediaFile;
use tokio::sync::Semaphore;

use super::error::ApiError;
use super::extract::AuthUser;
use super::internal_media::authorize;
use crate::cluster::calls::PeerAuthMode;
use crate::cluster::{Cluster, Purpose};
use crate::scrub_previews::{sweep, HeldSet, Manifest, ScrubPreviews, MAX_SHEET_BYTES};
use crate::state::AppState;

pub(crate) const PEER_PREFIX: &str = "/internal/media/scrub-previews/";
/// Peers answer from disk. Whoever is slower than this has no set, as far as
/// one viewer's seek bar is concerned.
const PEER_MANIFEST_WAIT: Duration = Duration::from_millis(1_500);
const PEER_SHEET_WAIT: Duration = Duration::from_secs(4);
/// One node's answer to whether it makes a set.
const PEER_OFFER_WAIT: Duration = Duration::from_secs(2);
/// The last part of the address that asks a node to make a set.
const MAKE: &str = "make";
const MAX_MANIFEST_BYTES: usize = 4 * 1024;
/// A sheet's address names the file revision and the recipe, so its body never
/// changes.
const SHEET_CACHE_CONTROL: &str = "private, max-age=604800, immutable";

/// Sheets being read for other nodes, in all and for each of them.
static PEER_READS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(8)));
static READS_BY_PEER: LazyLock<Mutex<HashMap<String, Arc<Semaphore>>>> =
    LazyLock::new(Mutex::default);

pub(crate) async fn enabled(applied: &plurx_core::store::AppliedView) -> bool {
    let value = applied
        .setting(plurx_core::store::keys::SCRUB_PREVIEWS)
        .await
        .ok()
        .flatten();
    plurx_core::store::stored_switch(value.as_deref(), true)
}

/// GET /api/v1/files/:id/scrub-previews
pub async fn manifest(
    _user: AuthUser,
    State(state): State<AppState>,
    Path(file_id): Path<i64>,
) -> Result<Response, ApiError> {
    let file = state
        .store
        .get_file(file_id)
        .await?
        .ok_or(ApiError::NotFound("file"))?;
    Ok(manifest_for_file(&state, &file).await)
}

/// GET /api/v1/files/:id/scrub-previews/:generation/:sheet
pub async fn sheet(
    _user: AuthUser,
    State(state): State<AppState>,
    Path((file_id, generation, index)): Path<(i64, String, u32)>,
) -> Result<Response, ApiError> {
    let file = state
        .store
        .get_file(file_id)
        .await?
        .ok_or(ApiError::NotFound("file"))?;
    sheet_for_file(&state, &file, &generation, index).await
}

/// The manifest of a file already resolved under the caller's authority.
pub(crate) async fn manifest_for_file(state: &AppState, file: &MediaFile) -> Response {
    let mut response = Json(best_manifest(state, file).await).into_response();
    // A set grows while the sweep works on it.
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn best_manifest(state: &AppState, file: &MediaFile) -> Manifest {
    let nothing = ScrubPreviews::nothing(file);
    if !enabled(&state.applied).await {
        return nothing;
    }
    let held = state.scrub_previews.held(file).await;
    let mut growing = match &held {
        Some(held) if held.growing() => Growing::Here,
        _ => Growing::Nowhere,
    };
    let mut best = held.map(|held| held.manifest);
    if !best.as_ref().is_some_and(Manifest::complete) {
        let generation = &nothing.generation;
        for (peer, held) in peer_sets(&state.cluster, &state.node_id, file.id, generation).await {
            if held.growing() && growing == Growing::Nowhere {
                growing = Growing::Peer(peer);
            }
            if best
                .as_ref()
                .is_none_or(|best| held.manifest.ready_tiles > best.ready_tiles)
            {
                best = Some(held.manifest);
            }
        }
    }
    let best = best.unwrap_or(nothing);
    if !best.complete() && file.video_codec.is_some() && state.scrub_previews.may_place(file.id) {
        let (state, file) = (state.clone(), file.clone());
        tokio::spawn(async move { place(&state, &file, growing).await });
    }
    best
}

/// Find the node to make this file's set.
async fn place(state: &AppState, file: &MediaFile, growing: Growing) {
    let here = &state.scrub_previews;
    let take_here = if sweep::is_worth_making(file) {
        let free = async {
            here.is_free_for(&state.transcode, file.id) && sweep::can_make_here(here, file).await
        };
        belongs_here(growing, free, |only| offer(state, file.id, only)).await
    } else {
        // The sweep knows when to look at it again.
        true
    };
    if take_here {
        here.want(file.id);
    }
}

/// Which node is adding to the set already.
#[derive(Debug, PartialEq, Eq)]
enum Growing {
    Nowhere,
    Here,
    Peer(String),
}

/// Whether this node makes the set, or another one took it. The node already
/// adding to it keeps it. If that one refuses, no other would start while its
/// set looks alive, so this node's sweep watches it and goes on if it stops.
/// Else this node if it is free, else the first other that is, and at last
/// this one beside its viewers.
async fn belongs_here<F: std::future::Future<Output = bool>>(
    growing: Growing,
    free: impl std::future::Future<Output = bool>,
    offer: impl Fn(Option<String>) -> F,
) -> bool {
    match growing {
        Growing::Here => true,
        Growing::Peer(peer) => !offer(Some(peer)).await,
        Growing::Nowhere => free.await || !offer(None).await,
    }
}

/// Ask other nodes one after the other, so at most one takes the file.
async fn offer(state: &AppState, file_id: i64, only: Option<String>) -> bool {
    let limit = tokio::time::Instant::now() + PEER_OFFER_WAIT;
    let Ok(Ok(peers)) = tokio::time::timeout_at(
        limit,
        state.cluster.directory().peers(Purpose::MediaWorkers),
    )
    .await
    else {
        return false;
    };
    let transport = state.cluster.calls();
    let path = format!("{PEER_PREFIX}{file_id}/{MAKE}");
    for peer in peers.reachable() {
        let Some(base) = peer.http_base.as_deref() else {
            continue;
        };
        if peer.node_id == state.node_id || only.as_ref().is_some_and(|only| *only != peer.node_id)
        {
            continue;
        }
        let answer = transport
            .request(
                &peer.node_id,
                base,
                reqwest::Method::POST,
                &path,
                Vec::new(),
                tokio::time::Instant::now() + PEER_OFFER_WAIT,
                MAX_MANIFEST_BYTES,
                PeerAuthMode::ExactRequest,
            )
            .await;
        if answer.is_ok_and(|answer| answer.status == reqwest::StatusCode::ACCEPTED) {
            return true;
        }
    }
    false
}

/// Another node's viewer opened this file. 202 when this node is free and
/// starts on it, 409 when it has something else to do.
pub(crate) async fn peer_make(
    State(state): State<AppState>,
    Path(file_id): Path<i64>,
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    let path = format!("{PEER_PREFIX}{file_id}/{MAKE}");
    authorize(&state, &headers, "POST", &path, &[]).await?;
    let file = peer_file(&state, file_id).await?;
    Ok(take(&state, &file).await)
}

async fn take(state: &AppState, file: &MediaFile) -> StatusCode {
    let here = &state.scrub_previews;
    if !sweep::is_worth_making(file)
        || !here.is_free_for(&state.transcode, file.id)
        || !sweep::can_make_here(here, file).await
    {
        return StatusCode::CONFLICT;
    }
    here.want(file.id);
    StatusCode::ACCEPTED
}

pub(crate) async fn sheet_for_file(
    state: &AppState,
    file: &MediaFile,
    generation: &str,
    index: u32,
) -> Result<Response, ApiError> {
    const ABSENT: ApiError = ApiError::NotFound("scrub preview sheet");
    if !enabled(&state.applied).await || crate::scrub_previews::generation(file) != generation {
        return Err(ABSENT);
    }
    if let Some(response) = local_sheet(state, file, generation, index)
        .await
        .map_err(|error| ApiError::ServiceUnavailable(format!("scrub preview cache: {error}")))?
    {
        return Ok(response);
    }
    let path = format!("{PEER_PREFIX}{}/{generation}/{index}", file.id);
    let wait = tokio::time::Instant::now() + PEER_SHEET_WAIT;
    let jpeg = |_, body: Vec<u8>| body.starts_with(b"\xff\xd8\xff").then_some(body);
    let found = ask_peers(
        (&state.cluster, &state.node_id),
        &path,
        wait,
        MAX_SHEET_BYTES,
        jpeg,
        |_| true,
    )
    .await
    .pop()
    .ok_or(ABSENT)?;
    Ok(sheet_response(found, None, file.id, generation, index))
}

async fn local_sheet(
    state: &AppState,
    file: &MediaFile,
    generation: &str,
    index: u32,
) -> std::io::Result<Option<Response>> {
    Ok(state
        .scrub_previews
        .sheet(file, generation, index)
        .await?
        .map(|(bytes, pin)| sheet_response(bytes, pin, file.id, generation, index)))
}

fn sheet_response(
    bytes: Vec<u8>,
    pin: Option<crate::playback_cache::CachePin>,
    file_id: i64,
    generation: &str,
    index: u32,
) -> Response {
    let etag = format!("\"scrub-{file_id}-{generation}-{index}\"");
    let mut response = super::chapter_thumbs::jpeg_response(bytes, &etag, pin);
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(SHEET_CACHE_CONTROL),
    );
    response
}

/// Ask every reachable node at once and return what `read` makes of each
/// answer, up to the first that is `enough`: a node that hangs is not waited
/// for once another has what was asked for.
async fn ask_peers<T>(
    (cluster, node_id): (&Cluster, &str),
    path: &str,
    deadline: tokio::time::Instant,
    limit: usize,
    read: impl Fn(String, Vec<u8>) -> Option<T>,
    enough: impl Fn(&T) -> bool,
) -> Vec<T> {
    let Ok(Ok(peers)) =
        tokio::time::timeout_at(deadline, cluster.directory().peers(Purpose::MediaWorkers)).await
    else {
        return Vec::new();
    };
    let transport = cluster.calls();
    let requests: Vec<_> = peers
        .reachable()
        .filter(|peer| peer.node_id != node_id)
        .filter_map(|peer| Some((peer.node_id.clone(), peer.http_base.clone()?)))
        .map(|(peer, base)| {
            let transport = &transport;
            async move {
                let answer = transport
                    .request(
                        &peer,
                        &base,
                        reqwest::Method::GET,
                        path,
                        Vec::new(),
                        deadline,
                        limit,
                        PeerAuthMode::ExactRequest,
                    )
                    .await
                    .ok()?;
                (answer.status == reqwest::StatusCode::OK).then_some((peer, answer.body))
            }
        })
        .collect();
    gather(
        crate::cluster::calls::race_holders(requests, deadline),
        read,
        enough,
    )
    .await
}

async fn gather<T>(
    answers: impl futures_util::Stream<Item = Option<(String, Vec<u8>)>>,
    read: impl Fn(String, Vec<u8>) -> Option<T>,
    enough: impl Fn(&T) -> bool,
) -> Vec<T> {
    let mut answers = std::pin::pin!(answers);
    let mut found = Vec::new();
    while let Some(answer) = answers.next().await {
        let Some(value) = answer.and_then(|(peer, body)| read(peer, body)) else {
            continue;
        };
        let last = enough(&value);
        found.push(value);
        if last {
            break;
        }
    }
    found
}

/// The sets other nodes hold for this revision of a file, up to a complete
/// one. A tile of another cut would show the wrong moment.
async fn peer_sets(
    cluster: &Cluster,
    node_id: &str,
    file_id: i64,
    generation: &str,
) -> Vec<(String, HeldSet)> {
    let path = format!("{PEER_PREFIX}{file_id}");
    let deadline = tokio::time::Instant::now() + PEER_MANIFEST_WAIT;
    let read = |peer, body: Vec<u8>| {
        let held: HeldSet = serde_json::from_slice(&body).ok()?;
        (held.manifest.plausible() && held.manifest.generation == generation)
            .then_some((peer, held))
    };
    ask_peers(
        (cluster, node_id),
        &path,
        deadline,
        MAX_MANIFEST_BYTES,
        read,
        |(_, held)| held.manifest.complete(),
    )
    .await
}

/// `POST {PEER_PREFIX}{file_id}/make`, which a learner answers too: its sweep
/// runs like any other node's.
pub(crate) fn peer_make_eligible(path: &str) -> bool {
    path.strip_prefix(PEER_PREFIX)
        .and_then(|rest| rest.strip_suffix(MAKE)?.strip_suffix('/'))
        .is_some_and(|id| id.parse::<i64>().is_ok_and(|id| id > 0))
}

/// `PEER_PREFIX` followed by exactly a file, or a file, generation and sheet.
pub(crate) fn peer_route_eligible(path: &str) -> bool {
    path.strip_prefix(PEER_PREFIX).is_some_and(|rest| {
        let fields = rest.split('/').collect::<Vec<_>>();
        let file = |value: &str| value.parse::<i64>().is_ok_and(|id| id > 0);
        match fields.as_slice() {
            [id] => file(id),
            [id, generation, sheet] => {
                file(id)
                    && crate::scrub_previews::valid_generation(generation)
                    && sheet.parse::<u32>().is_ok()
            }
            _ => false,
        }
    })
}

/// This node's set, for another node. Never asks a third one.
pub(crate) async fn peer_manifest(
    State(state): State<AppState>,
    Path(file_id): Path<i64>,
    headers: HeaderMap,
) -> Result<Json<HeldSet>, StatusCode> {
    let path = format!("{PEER_PREFIX}{file_id}");
    authorize(&state, &headers, "GET", &path, &[]).await?;
    let file = peer_file(&state, file_id).await?;
    state
        .scrub_previews
        .held(&file)
        .await
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

pub(crate) async fn peer_sheet(
    State(state): State<AppState>,
    Path((file_id, generation, index)): Path<(i64, String, u32)>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let path = format!("{PEER_PREFIX}{file_id}/{generation}/{index}");
    let peer = authorize(&state, &headers, "GET", &path, &[]).await?;
    let _all = PEER_READS
        .clone()
        .try_acquire_owned()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let reads = READS_BY_PEER
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .entry(peer)
        .or_insert_with(|| Arc::new(Semaphore::new(4)))
        .clone();
    let _one = reads
        .try_acquire_owned()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let file = peer_file(&state, file_id).await?;
    local_sheet(&state, &file, &generation, index)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::NOT_FOUND)
}

async fn peer_file(state: &AppState, file_id: i64) -> Result<MediaFile, StatusCode> {
    if !enabled(&state.applied).await {
        return Err(StatusCode::NOT_FOUND);
    }
    state
        .store
        .get_file(file_id)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::NOT_FOUND)
}

/// What the sweep needs from the daemon.
struct Host {
    applied: plurx_core::store::AppliedView,
    cluster: Cluster,
    node_id: String,
}

#[async_trait::async_trait]
impl crate::scrub_previews::sweep::SweepHost for Host {
    async fn enabled(&self) -> bool {
        enabled(&self.applied).await
    }

    async fn elsewhere(&self, file_id: i64, generation: &str) -> Vec<(String, HeldSet)> {
        peer_sets(&self.cluster, &self.node_id, file_id, generation).await
    }
}

pub(crate) fn sweep_deps(state: &AppState) -> crate::scrub_previews::sweep::SweepDeps {
    crate::scrub_previews::sweep::SweepDeps {
        store: Arc::clone(&state.store),
        node_id: state.node_id.clone(),
        transcode: Arc::clone(&state.transcode),
        runtime_cache: state.runtime_cache_dir.clone(),
        previews: Arc::clone(&state.scrub_previews),
        host: Arc::new(Host {
            applied: state.applied.clone(),
            cluster: state.cluster.clone(),
            node_id: state.node_id.clone(),
        }),
    }
}

#[cfg(test)]
mod tests;
