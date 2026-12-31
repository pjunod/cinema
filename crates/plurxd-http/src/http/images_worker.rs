//! Durable artwork preparation. The queue owns execution and delivery; the
//! existing artwork cache owns bytes, read admission, identity and eviction.
use super::*;
use plurx_core::process::bounded::{with_original_work_keeper, OriginalWorkKeeper};
use plurx_core::store::background_jobs::{
    CandidateCursor, CandidateQuery, ClaimJob, JobKind, JobPayload, JobSettlement,
};
use plurx_core::store::background_jobs_artwork::{
    ArtworkLocation, ArtworkVariantSpec, ARTWORK_PIPELINE,
};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub(super) struct CachedLocation {
    observed: Instant,
    location: Option<ArtworkLocation>,
}

pub(super) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}
#[cfg(test)]
tokio::task_local! {
    /// Stands in for the derivative encoder of one directly awaited pass.
    static DERIVATIVE_ENCODER: String;
}

fn derivative_encoder() -> String {
    #[cfg(test)]
    if let Ok(encoder) = DERIVATIVE_ENCODER.try_with(Clone::clone) {
        return encoder;
    }
    crate::ffmpeg::ffmpeg_bin()
}

/// PNG output is keyed apart: it is written as RGBA since a palette PNG lost
/// its transparency, and only those variants need deriving again.
async fn pipeline(format: &str) -> String {
    let output = if format == "png" { "-rgba" } else { "" };
    format!(
        "{ARTWORK_PIPELINE}{output}:{}",
        crate::ffmpeg::fragment_index_engine_digest().await
    )
}
pub(super) async fn spec(
    digest: [u8; 32],
    size: ArtworkSize,
    source: &str,
) -> Option<ArtworkVariantSpec> {
    let format = match FsPath::new(source)
        .extension()?
        .to_str()?
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "jpeg",
        "gif" | "png" => "png",
        "webp" => "webp",
        _ => return None,
    };
    let spec = ArtworkVariantSpec {
        source_name: source.into(),
        source_sha256: hex::encode(digest),
        width: size.width()?,
        format: format.into(),
        pipeline: pipeline(format).await,
    };
    spec.validate().ok()?;
    Some(spec)
}
fn size(spec: &ArtworkVariantSpec) -> Option<ArtworkSize> {
    match spec.width {
        300 => Some(ArtworkSize::W300),
        500 => Some(ArtworkSize::W500),
        780 => Some(ArtworkSize::W780),
        _ => None,
    }
}
fn filename(spec: &ArtworkVariantSpec) -> Option<String> {
    let digest: [u8; 32] = hex::decode(&spec.source_sha256).ok()?.try_into().ok()?;
    let base = derivative_filename(digest, size(spec)?, &spec.source_name)?;
    let (stem, extension) = base.rsplit_once('.')?;
    let pipeline = hex::encode(Sha256::digest(spec.pipeline.as_bytes()));
    Some(format!("{stem}-{}.{extension}", &pipeline[..16]))
}
pub(super) fn location_filename(location: &ArtworkLocation) -> Option<String> {
    location.spec.validate().ok()?;
    let key = location.spec.artifact_key();
    let blob = &location.blob_sha256;
    if blob.len() != 64 || !blob.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("variant-{key}-b{blob}.{}", location.spec.format))
}

pub(super) fn published_key(filename: &str) -> Option<&str> {
    let (stem, extension) = filename.rsplit_once('.')?;
    if !matches!(extension, "jpeg" | "png" | "webp") {
        return None;
    }
    let (key, blob) = stem.strip_prefix("variant-")?.split_once("-b")?;
    (key.len() == 64
        && blob.len() == 64
        && key
            .bytes()
            .chain(blob.bytes())
            .all(|b| b.is_ascii_hexdigit()))
    .then_some(key)
}

pub(super) fn staging_owner(filename: &str) -> Option<(String, i64)> {
    let body = filename.trim_start_matches('.').strip_prefix("work-")?;
    let id = body.get(..36)?;
    uuid::Uuid::parse_str(id).ok()?;
    let fence = body.get(37..)?.split('.').next()?.parse::<i64>().ok()?;
    (body.as_bytes().get(36) == Some(&b'-') && fence > 0).then(|| (id.into(), fence))
}

async fn remember(state: &AppState, key: &str, location: Option<ArtworkLocation>) {
    let mut entries = state.artwork_fetch.variants.lock().await;
    if entries.len() >= VERIFIED_ARTWORK_CACHE && !entries.contains_key(key) {
        // Disposable proof cache: dropping an entry restores an authority read,
        // never invents permission to serve an uncommitted filesystem orphan.
        if let Some(oldest) = entries
            .iter()
            .min_by_key(|(_, value)| value.observed)
            .map(|(key, _)| key.clone())
        {
            entries.remove(&oldest);
        }
    }
    entries.insert(
        key.into(),
        CachedLocation {
            observed: Instant::now(),
            location,
        },
    );
}
async fn local_location(state: &AppState, key: &str) -> Option<ArtworkLocation> {
    read_local_location(state, key).await.ok().flatten()
}
/// This node's location row for `key`. An error is a store read that failed,
/// which says nothing about whether the node holds the artwork.
async fn read_local_location(
    state: &AppState,
    key: &str,
) -> Result<Option<ArtworkLocation>, StoreError> {
    if let Some(entry) = state.artwork_fetch.variants.lock().await.get(key).cloned() {
        let ttl = if entry.location.is_some() {
            VERIFIED_ARTWORK_TTL
        } else {
            Duration::from_secs(5)
        };
        if entry.observed.elapsed() < ttl {
            return Ok(entry.location);
        }
    }
    let location = state
        .store
        .artwork_locations(key, now_ms())
        .await?
        .into_iter()
        .find(|location| location.node_id == state.node_id);
    remember(state, key, location.clone()).await;
    Ok(location)
}
/// This node's location row claims bytes the node could not produce, so the
/// row is in doubt. Verification owns the truth of a location row
/// ([`verify_location`]): it reads the bytes again, and when they are not
/// the row's it retires the row and plans the repair (a copy from another
/// holder, else a rebuild by the original derivative). This asks for that
/// verification now rather than at the row's turn in the periodic rota, at
/// most once an hour for one generation of the row.
async fn question_location(state: &AppState, location: &ArtworkLocation) {
    let generation = format!(
        "{}:{}:unservable",
        location.blob_sha256, location.built_at_ms
    );
    match crate::artifact_integrity::enqueue_artifact(
        &state.store,
        &state.node_id,
        format!("artwork:{}", location.artifact_key),
        &generation,
        now_ms(),
    )
    .await
    {
        Ok(()) => state.artwork_fetch.wake.notify_one(),
        Err(error) => tracing::warn!(%error, "artwork verification admission failed"),
    }
}
/// What this node made of a request for the bytes its location row names.
enum Served {
    Response(Response),
    /// The bytes are not there, or are not the row's.
    Without,
    /// They could not be read, which says nothing about the row.
    Unreadable,
}
async fn serve_location(
    state: &AppState,
    location: &ArtworkLocation,
    headers: &HeaderMap,
) -> Result<Served, ApiError> {
    let Some(name) = location_filename(location) else {
        return Ok(Served::Without);
    };
    let root = state.artwork_dir.join(DERIVED_DIR);
    let path = root.join(&name);
    if let Some(digest) = cached_not_modified(&state.artwork_fetch, &path, &name, headers).await {
        if hex::encode(digest) == location.blob_sha256 {
            return Ok(Served::Response(not_modified_artwork_response(digest)));
        }
    }
    match read_verified_local_artwork(&state.artwork_fetch, path.clone(), &name).await {
        LocalArtworkRead::Verified(bytes)
            if hex::encode(bytes.digest) == location.blob_sha256
                && bytes.bytes.len() as i64 == location.bytes =>
        {
            Ok(Served::Response(admitted_artwork_response(
                &path,
                bytes,
                ARTWORK_CACHE_CONTROL,
                &[],
            )))
        }
        LocalArtworkRead::Verified(bytes) => {
            if let Some(identity) = bytes.identity {
                quarantine_corrupt_artwork_digest(
                    &state.artwork_fetch,
                    &root,
                    &name,
                    identity,
                    None,
                    Some(location.blob_sha256.clone()),
                )
                .await;
            }
            Ok(Served::Without)
        }
        LocalArtworkRead::Capacity => Err(artwork_capacity_error()),
        LocalArtworkRead::Unreadable => Ok(Served::Unreadable),
        LocalArtworkRead::Missing | LocalArtworkRead::Corrupt(_) => Ok(Served::Without),
    }
}
pub(super) async fn serve_local_variant(
    state: &AppState,
    spec: &ArtworkVariantSpec,
    headers: &HeaderMap,
) -> Result<Option<Response>, ApiError> {
    let Some(location) = local_location(state, &spec.artifact_key()).await else {
        return Ok(None);
    };
    // A viewer is served another way whichever it is.
    Ok(match serve_location(state, &location, headers).await? {
        Served::Response(response) => Some(response),
        Served::Without | Served::Unreadable => None,
    })
}
/// Sharing reads a fresh publication selection rather than the disposable
/// twenty-four-hour node-local proof cache. The same closed spec/name grammar
/// applies; no worker or scheduler is started by this read.
pub(super) async fn shared_local_variant(
    state: &AppState,
    spec: &ArtworkVariantSpec,
) -> Option<ArtworkLocation> {
    state
        .store
        .artwork_locations(&spec.artifact_key(), now_ms())
        .await
        .ok()?
        .into_iter()
        .find(|location| {
            location.node_id == state.node_id
                && location.spec.artifact_key() == spec.artifact_key()
                && location_filename(location).is_some()
        })
}
pub(super) async fn serve_peer_variant(
    state: &AppState,
    key: &str,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    if key.len() != 64
        || !key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(ApiError::BadRequest("invalid artwork variant key".into()));
    }
    // Not found is this node's answer that it does not hold the artwork, and
    // the asking hydration takes it as one. A store read that failed is not
    // that answer.
    let location = read_local_location(state, key)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "artwork location unavailable for a peer");
            ApiError::ServiceUnavailable("artwork locations are unavailable".into())
        })?
        .ok_or(ApiError::NotFound("artwork variant"))?;
    match serve_location(state, &location, headers).await? {
        Served::Response(response) => Ok(response),
        Served::Unreadable => Err(ApiError::ServiceUnavailable(
            "artwork could not be read".into(),
        )),
        Served::Without => {
            // The row a peer trusted is false as far as this read can tell.
            question_location(state, &location).await;
            Err(ApiError::NotFound("artwork variant"))
        }
    }
}

/// The peers that were asked for a copy none of them supplied, and those
/// among them (by base URL) that gave no answer.
#[derive(Debug, Default)]
struct PeersAsked {
    peers: Vec<plurx_core::cluster::membership_types::ActivityPeer>,
    silent: Vec<String>,
}

/// Why a copy from a peer left nothing in the local cache.
#[derive(Debug)]
enum CopyMiss {
    /// The peers were asked and none supplied it.
    Asked(PeersAsked),
    /// No peer was asked: a transfer permit, the HTTP client, the request's
    /// signature or the peer directory was not to be had, or the worker was
    /// stopped first.
    NotAsked,
    /// A peer supplied the bytes and they could not be written here.
    Output,
}

/// Copy `location`'s bytes from a peer into the local cache.
async fn copy_from_peer(
    state: &AppState,
    location: &ArtworkLocation,
    cancel: &CancellationToken,
) -> Result<(), CopyMiss> {
    let _peer = state
        .artwork_fetch
        .peer_permit()
        .ok_or(CopyMiss::NotAsked)?;
    let _bytes = state
        .artwork_fetch
        .local_permit(MAX_ARTWORK_BYTES)
        .await
        .ok_or(CopyMiss::NotAsked)?;
    let client = state.artwork_fetch.client().ok_or(CopyMiss::NotAsked)?;
    let name = format!("variant-{}", location.artifact_key);
    let auth = state
        .cluster
        .artwork()
        .sign(&name)
        .map_err(|_| CopyMiss::NotAsked)?;
    let peers = state
        .cluster
        .artwork()
        .peers()
        .await
        .map_err(|_| CopyMiss::NotAsked)?;
    let bases = peers
        .iter()
        .filter_map(|peer| peer.http_base.clone())
        .collect::<Vec<_>>();
    let found = tokio::select! {
        () = cancel.cancelled() => return Err(CopyMiss::NotAsked),
        found = fetch_peer_artwork_answers(&client, &bases, &name, &auth, Some((&location.blob_sha256, location.bytes))) => found,
    };
    if cancel.is_cancelled() {
        return Err(CopyMiss::NotAsked);
    }
    let Some(bytes) = found.bytes else {
        return Err(CopyMiss::Asked(PeersAsked {
            peers,
            silent: found.silent,
        }));
    };
    let directory = ensure_derived_dir(&state.artwork_dir)
        .await
        .map_err(|_| CopyMiss::Output)?;
    let local_name = location_filename(location).ok_or(CopyMiss::Output)?;
    plurx_core::fs_secure::atomic_write_child(&directory, &local_name, &bytes)
        .await
        .map_err(|_| CopyMiss::Output)?;
    state.artwork_fetch.forget(&local_name).await;
    Ok(())
}

/// The holder a copy no peer supplied waits for, when it was missed because a
/// node that holds it could not be asked: a holder that is still a member of the cluster and
/// either is not offered by the peer directory (it is not serving) or gave no
/// answer. That says nothing about the artwork, so the attempt is not charged
/// and the job waits for the holder. A holder that has left the cluster is not
/// waited for, and holders that all answered without the bytes are a verdict.
fn unreachable_holder<'a>(
    holders: &[&'a str],
    members: &[plurx_core::cluster::membership_types::ClusterNodeRecord],
    asked: &PeersAsked,
) -> Option<&'a str> {
    holders.iter().copied().find(|holder| {
        members
            .iter()
            .any(|member| member.node_id == *holder && !member.removal_pending)
            && asked
                .peers
                .iter()
                .find(|peer| peer.node_id == *holder)
                .and_then(|peer| peer.http_base.as_ref())
                .is_none_or(|base| asked.silent.contains(base))
    })
}

/// The uncharged yield code of a hydration whose holder could not be asked.
const HOLDER_UNREACHABLE: &str = "artwork_holder_unreachable";

/// The uncharged yield code of a hydration that asked no holder, because the
/// copy could not start on this node.
const COPY_DEFERRED: &str = "artwork_copy_deferred";

/// The stop code of a hydration left with no node to copy from.
const NOT_HELD: &str = plurx_core::store::background_jobs::ARTWORK_NOT_HELD;

/// Why a preparation published nothing.
#[derive(Debug)]
enum PrepareError {
    /// The node that holds the bytes could not be asked
    /// ([`unreachable_holder`]).
    HolderUnreachable(String),
    /// No holder was asked: the copy could not start here
    /// ([`CopyMiss::NotAsked`]), or the cluster roster that says which
    /// holders are still members could not be read.
    CopyDeferred,
    /// No other node advertises the artwork, so a hydration has nothing to
    /// copy and no manifest to copy it by.
    NotHeld,
    /// A read or write of the store failed.
    Store(String),
    /// The local artwork cache could not be written or read back.
    Cache(String),
    /// A verdict on the work itself.
    Failed(String),
}

impl PrepareError {
    fn store(error: StoreError) -> Self {
        Self::Store(error.to_string())
    }

    /// The uncharged code this outcome hands the job back under, if any.
    fn hand_back_code(&self) -> Option<&'static str> {
        match self {
            Self::HolderUnreachable(_) => Some(HOLDER_UNREACHABLE),
            Self::CopyDeferred => Some(COPY_DEFERRED),
            _ => None,
        }
    }
}

impl From<String> for PrepareError {
    fn from(reason: String) -> Self {
        Self::Failed(reason)
    }
}

impl From<&str> for PrepareError {
    fn from(reason: &str) -> Self {
        Self::Failed(reason.to_owned())
    }
}

impl std::fmt::Display for PrepareError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HolderUnreachable(holder) => {
                write!(f, "artwork holder {holder} is unreachable")
            }
            Self::CopyDeferred => f.write_str("no artwork holder could be asked"),
            Self::NotHeld => f.write_str("no node holds the artwork"),
            Self::Store(reason) | Self::Cache(reason) | Self::Failed(reason) => f.write_str(reason),
        }
    }
}

/// The checkpoint field naming the node a handed-back job waits for. The
/// store's blocked rule reads it for a job whose last attempt was handed back
/// as [`HOLDER_UNREACHABLE`].
const WAITING_FOR_NODE: &str = "waiting_for_node";

/// How many times in a row the job was handed back under `code` up to now:
/// its finished attempts, newest first (`job_attempts`), until one that
/// ended another way. The store retains a job's last sixteen attempts, more
/// than the back-off distinguishes.
fn consecutive_hand_backs(
    attempts: &[plurx_core::store::background_jobs::JobAttemptObservation],
    code: &str,
) -> i64 {
    attempts
        .iter()
        .filter(|attempt| attempt.finished_at_ms.is_some())
        .take_while(|attempt| {
            attempt.outcome.as_deref() == Some("yielded")
                && attempt.error_code.as_deref() == Some(code)
        })
        .count() as i64
}

/// How an attempt of job `id` that published nothing settles.
///
/// - An interrupted worker hands the job back uncharged.
/// - So does a holder that could not be asked, and a copy that could not
///   start here: neither says anything about the artwork. The wait grows
///   with `hand_backs`, the consecutive hand-backs for that reason so far
///   ([`consecutive_hand_backs`]). For an unreachable holder the job's
///   `checkpoint` gains the holder's id.
/// - A hydration with no node left to copy from is stopped (the job ends
///   cancelled): there is nothing to run again.
/// - Anything else is a charged failure, backed off by the `failed` attempts
///   so far, under the code of what failed: the store, the local artwork
///   cache, or the work itself (`artwork_unavailable`).
fn unpublished_settlement(
    result: &Result<bool, PrepareError>,
    interrupted: bool,
    (id, failed, hand_backs, checkpoint): (&str, i64, i64, Option<&serde_json::Value>),
    now_ms: i64,
) -> JobSettlement {
    let charged = |error_code: &str| JobSettlement::Retry {
        error_code: error_code.into(),
        not_before_ms: now_ms.saturating_add(crate::background_jobs::retry_delay_ms(id, failed)),
    };
    let handed_back = now_ms.saturating_add(crate::background_jobs::retry_delay_ms(id, hand_backs));
    if interrupted {
        return JobSettlement::Yield {
            error_code: Some("worker_interrupted".into()),
            not_before_ms: now_ms.saturating_add(5000),
            checkpoint: None,
        };
    }
    match result {
        Err(PrepareError::HolderUnreachable(holder)) => {
            // The checkpoint replaces the job's, so what it held is kept.
            let mut waiting = match checkpoint {
                Some(serde_json::Value::Object(kept)) => kept.clone(),
                _ => serde_json::Map::new(),
            };
            waiting.insert(WAITING_FOR_NODE.into(), holder.as_str().into());
            JobSettlement::Yield {
                error_code: Some(HOLDER_UNREACHABLE.into()),
                not_before_ms: handed_back,
                checkpoint: Some(waiting.into()),
            }
        }
        Err(PrepareError::CopyDeferred) => JobSettlement::Yield {
            error_code: Some(COPY_DEFERRED.into()),
            not_before_ms: handed_back,
            checkpoint: None,
        },
        Err(PrepareError::NotHeld) => JobSettlement::Stop {
            error_code: NOT_HELD.into(),
        },
        Err(PrepareError::Store(_)) => charged("store_unavailable"),
        Err(PrepareError::Cache(_)) => charged("cache_unavailable"),
        Err(PrepareError::Failed(_)) | Ok(_) => charged("artwork_unavailable"),
    }
}

async fn prepare(
    state: &AppState,
    job: &plurx_core::store::background_jobs::BackgroundJob,
    fence: &crate::background_jobs::JobFence,
    cancel: &CancellationToken,
) -> Result<bool, PrepareError> {
    let payload = job.supported_payload().map_err(|e| e.to_string())?;
    if let JobPayload::ArtifactVerify { artifact_key, .. } = &payload {
        return verify_location(state, artifact_key, fence, cancel).await;
    }
    let (key, supplied) = match payload {
        JobPayload::ArtworkDerivative { artifact_key, spec } => (artifact_key, Some(spec)),
        JobPayload::ArtifactHydrate { artifact_key, .. } => (
            artifact_key
                .strip_prefix("artwork:")
                .ok_or("not artwork")?
                .into(),
            None,
        ),
        _ => return Err("not artwork".into()),
    };
    let locations = state
        .store
        .artwork_locations(&key, now_ms())
        .await
        .map_err(PrepareError::store)?;
    let canonical = if locations.is_empty() {
        state
            .store
            .artwork_variant(&key)
            .await
            .map_err(PrepareError::store)?
    } else {
        None
    };
    let original = locations
        .iter()
        .find(|location| location.node_id == state.node_id)
        .or_else(|| locations.first())
        .or(canonical.as_ref());
    // A hydration has no manifest of its own: it copies what a location row
    // advertises. With no row, of any age, there is nothing to copy.
    let spec = supplied
        .clone()
        .or_else(|| original.map(|location| location.spec.clone()))
        .ok_or(PrepareError::NotHeld)?;
    let name = filename(&spec).ok_or("unsupported artwork variant")?;
    let directory = ensure_derived_dir(&state.artwork_dir)
        .await
        .map_err(|e| PrepareError::Cache(e.to_string()))?;
    let _flight = state
        .artwork_fetch
        .filename(&format!("variant:{key}"))
        .await;
    let mut verified = None;
    let mut generated = false;
    // Why a copy from a peer was missed, when one was tried.
    let mut missed = None;
    let staging = format!(
        ".work-{}-{}.{}",
        job.id,
        job.fence,
        name.rsplit_once('.').ok_or("missing artwork format")?.1
    );
    if let Some(original) = original {
        let mut destination = original.clone();
        destination.spec = spec.clone();
        let ready_name = location_filename(&destination).ok_or("invalid artwork location name")?;
        if let LocalArtworkRead::Verified(bytes) = read_verified_local_artwork(
            &state.artwork_fetch,
            directory.join(&ready_name),
            &ready_name,
        )
        .await
        {
            if hex::encode(bytes.digest) == original.blob_sha256
                && bytes.bytes.len() as i64 == original.bytes
            {
                verified = Some(bytes);
            }
        }
        if verified.is_none() {
            match copy_from_peer(state, &destination, cancel).await {
                Ok(()) => {
                    if let LocalArtworkRead::Verified(bytes) = read_verified_local_artwork(
                        &state.artwork_fetch,
                        directory.join(&ready_name),
                        &ready_name,
                    )
                    .await
                    {
                        if hex::encode(bytes.digest) == original.blob_sha256
                            && bytes.bytes.len() as i64 == original.bytes
                        {
                            verified = Some(bytes);
                        }
                    }
                }
                Err(miss) => missed = Some(miss),
            }
        }
    }
    if verified.is_none() {
        // Delivery never starts a second encoder. Only the one canonical
        // derivative job may rebuild an output whose holders are unavailable.
        if supplied.is_none() {
            // The bytes arrived and are not in the cache: this node's fault.
            match missed {
                Some(CopyMiss::Output) => {
                    return Err(PrepareError::Cache(
                        "copied artwork could not be written".into(),
                    ))
                }
                None => {
                    return Err(PrepareError::Cache(
                        "copied artwork could not be read back".into(),
                    ))
                }
                Some(CopyMiss::Asked(_) | CopyMiss::NotAsked) => {}
            }
            // This node's own row advertised bytes it does not have.
            if let Some(own) = locations
                .iter()
                .find(|location| location.node_id == state.node_id)
            {
                question_location(state, own).await;
            }
            let holders = locations
                .iter()
                .map(|location| location.node_id.as_str())
                .filter(|holder| *holder != state.node_id)
                .collect::<Vec<_>>();
            if holders.is_empty() {
                return Err(PrepareError::NotHeld);
            }
            let Some(CopyMiss::Asked(asked)) = missed else {
                return Err(PrepareError::CopyDeferred);
            };
            // A holder that could not be asked says nothing about the
            // artwork: the job waits for it uncharged. Only holders that
            // answered that they do not have it, or that left the cluster,
            // make this a failure. A holder that answers so has its own row
            // verified (`serve_peer_variant`), which retires the row when it
            // is false, so the next attempt does not trust it again.
            let roster = state
                .cluster
                .membership_status()
                .await
                .map_err(|_| PrepareError::CopyDeferred)?;
            if let Some(holder) = unreachable_holder(&holders, &roster.nodes, &asked) {
                return Err(PrepareError::HolderUnreachable(holder.to_owned()));
            }
            return Err("artwork holders unavailable".into());
        }
        if spec.pipeline != pipeline(&spec.format).await
            || !crate::ffmpeg::fragment_index_engine_is_current().await
        {
            return Err("artwork pipeline changed".into());
        }
        let source_path = state.artwork_dir.join(&spec.source_name);
        let LocalArtworkRead::Verified(source) = read_verified_local_artwork(
            &state.artwork_fetch,
            source_path.clone(),
            &spec.source_name,
        )
        .await
        else {
            return Err("artwork source unavailable".into());
        };
        if hex::encode(source.digest) != spec.source_sha256 {
            return Err("artwork source changed".into());
        }
        let identity = source
            .identity
            .ok_or("artwork source identity unavailable")?;
        generated = true;
        generate_derivative_cancellable(
            &state.artwork_fetch,
            DerivativeJob {
                runtime_cache: &state.runtime_cache_dir,
                source_path: &source_path,
                source_name: &spec.source_name,
                source_identity: identity,
                derived_dir: &directory,
                derived_name: &staging,
                size: size(&spec).ok_or("unsupported width")?,
            },
            &derivative_encoder(),
            Some(cancel),
        )
        .await?;
        if !crate::ffmpeg::fragment_index_engine_is_current().await {
            return Err("artwork pipeline changed".into());
        }
        if let LocalArtworkRead::Verified(bytes) =
            read_verified_local_artwork(&state.artwork_fetch, directory.join(&staging), &staging)
                .await
        {
            verified = Some(bytes);
        }
    }
    let bytes = verified.ok_or("artwork output unavailable")?;
    let (width, height) = image_dimensions(&name, &bytes.bytes).ok_or("invalid artwork output")?;
    if width == 0 || width > spec.width || height == 0 {
        return Err("invalid artwork dimensions".into());
    }
    if cancel.is_cancelled() {
        return Ok(false);
    }
    let location = ArtworkLocation {
        artifact_key: key.clone(),
        node_id: state.node_id.clone(),
        spec,
        blob_sha256: hex::encode(bytes.digest),
        bytes: bytes.bytes.len() as i64,
        built_by_node_id: original
            .map(|l| l.built_by_node_id.clone())
            .unwrap_or_else(|| state.node_id.clone()),
        built_at_ms: original.map(|l| l.built_at_ms).unwrap_or_else(now_ms),
        verified_at_ms: now_ms(),
    };
    let ready_name = location_filename(&location).ok_or("invalid artwork output name")?;
    if generated {
        plurx_core::fs_secure::atomic_write_child(&directory, &ready_name, &bytes.bytes)
            .await
            .map_err(|e| PrepareError::Cache(e.to_string()))?;
        state.artwork_fetch.forget(&ready_name).await;
        remove_derivative_temporary(&directory.join(&staging)).await;
    }
    if cancel.is_cancelled() {
        return Ok(false);
    }
    if !fence
        .publish_artwork(location.clone())
        .await
        .map_err(PrepareError::store)?
    {
        return Ok(false);
    }
    if generated {
        if let Some(size) = size(&location.spec) {
            record_derivative(size, DerivativeOutcome::Generated);
        }
    }
    remember(state, &key, Some(location)).await;
    state.artwork_fetch.landed.send_modify(|n| *n += 1);
    Ok(true)
}

pub(super) async fn request(state: &AppState, spec: ArtworkVariantSpec) {
    let key = spec.artifact_key();
    {
        let mut demands = state.artwork_fetch.demands.lock().await;
        if demands
            .get(&key)
            .is_some_and(|seen| seen.elapsed() < Duration::from_secs(30))
        {
            return;
        }
        if demands.len() >= VERIFIED_ARTWORK_CACHE && !demands.contains_key(&key) {
            if let Some(oldest) = demands
                .iter()
                .min_by_key(|(_, seen)| **seen)
                .map(|(key, _)| key.clone())
            {
                demands.remove(&oldest);
            }
        }
        demands.insert(key.clone(), Instant::now());
    }
    match state
        .store
        .enqueue_artwork_demand(spec, &state.node_id, now_ms())
        .await
    {
        Ok(_) => state.artwork_fetch.wake.notify_one(),
        Err(error) => {
            state.artwork_fetch.demands.lock().await.remove(&key);
            tracing::warn!(%error, "could not persist artwork demand");
        }
    }
}

async fn verify_location(
    state: &AppState,
    key: &str,
    fence: &crate::background_jobs::JobFence,
    cancel: &CancellationToken,
) -> Result<bool, PrepareError> {
    let key = key.strip_prefix("artwork:").ok_or("not artwork")?;
    let location = state
        .store
        .artwork_locations(key, now_ms())
        .await
        .map_err(PrepareError::store)?
        .into_iter()
        .find(|location| location.node_id == state.node_id);
    let Some(location) = location else {
        fence
            .settle(JobSettlement::Stop {
                error_code: "verification_location_retired".into(),
            })
            .await
            .map_err(PrepareError::store)?;
        return Ok(true);
    };
    let name = location_filename(&location).ok_or("invalid artwork locator")?;
    // Re-hash bytes even if a foreground read populated the disposable digest cache.
    state.artwork_fetch.forget(&name).await;
    let result = read_verified_local_artwork(
        &state.artwork_fetch,
        state.artwork_dir.join(DERIVED_DIR).join(&name),
        &name,
    )
    .await;
    if cancel.is_cancelled() {
        return Ok(false);
    }
    let valid = match result {
        LocalArtworkRead::Capacity => {
            cancel.cancel();
            return Ok(false);
        }
        LocalArtworkRead::Verified(bytes) => {
            hex::encode(bytes.digest) == location.blob_sha256
                && bytes.bytes.len() as i64 == location.bytes
        }
        // A disk or descriptor fault here is not evidence against the row:
        // retiring it would drop good artwork. The verification runs again.
        LocalArtworkRead::Unreadable => {
            return Err(PrepareError::Cache("artwork could not be read".into()))
        }
        LocalArtworkRead::Missing | LocalArtworkRead::Corrupt(_) => false,
    };
    let published = fence
        .verify_artwork(location, valid)
        .await
        .map_err(PrepareError::store)?;
    if published {
        remember(state, key, None).await;
    }
    Ok(published)
}

pub(crate) async fn run(state: AppState) {
    let boot = uuid::Uuid::new_v4().to_string();
    let mut cursor: Option<CandidateCursor> = None;
    let mut pacing = crate::background_jobs::IdlePoll::new();
    let mut next_verification = Instant::now();
    loop {
        let now = Instant::now();
        if now >= next_verification
            && state
                .jobs
                .execution_authority()
                .may_execute_job(JobKind::ArtifactVerify)
                .await
            && crate::artifact_integrity::discovery_due(
                &mut next_verification,
                now,
                state.transcode.fragment_worker_may_start(),
            )
        {
            match state
                .store
                .artwork_verification_candidates(&state.node_id)
                .await
            {
                Ok(locations) => {
                    for location in locations.into_iter().take(8) {
                        let generation =
                            format!("{}:{}", location.blob_sha256, location.built_at_ms);
                        if let Err(error) = crate::artifact_integrity::enqueue_artifact(
                            &state.store,
                            &state.node_id,
                            format!("artwork:{}", location.artifact_key),
                            &generation,
                            now_ms(),
                        )
                        .await
                        {
                            tracing::warn!(%error,"artwork verification admission failed");
                        }
                    }
                }
                Err(error) => tracing::warn!(%error,"artwork verification discovery failed"),
            }
        }
        let mapped_progress = super::jellyfin_artwork_pass(&state).await;
        let progressed = pass(&state, &boot, &mut cursor)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "durable artwork pass failed");
                false
            });
        let progressed = progressed || mapped_progress;
        tokio::select! {
            () = state.artwork_fetch.wake.notified() => {},
            () = tokio::time::sleep(pacing.after_completion(progressed)) => {},
        }
    }
}
async fn pass(
    state: &AppState,
    boot: &str,
    cursor: &mut Option<CandidateCursor>,
) -> Result<bool, StoreError> {
    let authority = state.jobs.execution_authority();
    if authority.may_run_cluster_jobs().await {
        state.jobs.enqueue_artifact_deliveries().await;
    }
    let mut kinds = Vec::new();
    for kind in [
        JobKind::ArtworkDerivative,
        JobKind::ArtifactHydrate,
        JobKind::ArtifactVerify,
    ] {
        if authority.may_execute_job(kind).await {
            kinds.push(kind);
        }
    }
    if kinds.is_empty() {
        return Ok(false);
    }
    let mut page = state
        .store
        .job_candidates(CandidateQuery {
            node_id: state.node_id.clone(),
            kinds,
            after: cursor.clone(),
            now_ms: now_ms(),
            limit: 128,
            admissible_only: false,
        })
        .await?;
    page.jobs.retain(|job| match job.supported_payload() {
        Ok(JobPayload::ArtworkDerivative { .. }) => true,
        Ok(JobPayload::ArtifactHydrate {
            artifact_key,
            target_node_id,
        })
        | Ok(JobPayload::ArtifactVerify {
            artifact_key,
            target_node_id,
            ..
        }) => artifact_key.starts_with("artwork:") && target_node_id == state.node_id,
        _ => false,
    });
    if page.jobs.is_empty() {
        *cursor = page.next;
        return Ok(false);
    }
    // Artwork is only made or fetched because somebody asked to see it, so it
    // runs beside playback and scans. Verification has no viewer and waits for
    // an idle node.
    let (wanted, upkeep): (Vec<_>, Vec<_>) = page.jobs.into_iter().partition(|job| {
        !matches!(
            job.supported_payload(),
            Ok(JobPayload::ArtifactVerify { .. })
        )
    });
    for (jobs, wanted) in [(wanted, true), (upkeep, false)] {
        if jobs.is_empty() {
            continue;
        }
        match run_first(state, boot, &authority, jobs, wanted).await? {
            Ran::NothingHere => {}
            Ran::NotAdmitted if wanted => return Ok(false),
            // A scan can keep verification waiting for hours; the posters on
            // the next page do not wait with it.
            Ran::NotAdmitted => {}
            Ran::Settled(published) => {
                *cursor = None;
                return Ok(published);
            }
        }
    }
    *cursor = page.next;
    Ok(false)
}

/// What one admission did with its candidates.
enum Ran {
    /// The node had no room; the candidates were not looked at.
    NotAdmitted,
    /// None of them can run on this node.
    NothingHere,
    /// One was tried, or had to wait; whether it was published.
    Settled(bool),
}

/// Run the first of `jobs` this node can run. One job at a time: a
/// derivative's ffmpeg is bounded to one thread (`images::derivative_command`),
/// and hydrate and verify only move and hash bytes.
async fn run_first(
    state: &AppState,
    boot: &str,
    authority: &Arc<dyn plurx_core::cluster::coordination::ClusterJobAuthority>,
    jobs: Vec<plurx_core::store::background_jobs::BackgroundJob>,
    wanted: bool,
) -> Result<Ran, StoreError> {
    let admission = if wanted {
        state.transcode.admit_wanted_artwork().await
    } else {
        state.transcode.admit_fragment(1).await
    };
    let Some(admission) = admission else {
        return Ok(Ran::NotAdmitted);
    };
    let Some(_derive) = state.artwork_fetch.derive_permit().await else {
        return Ok(Ran::NotAdmitted);
    };

    // A child keeps the admission until it is reaped, so a dropped pass cannot
    // free the thread under a running encoder.
    let admission = Arc::new(admission);
    let keeper: Arc<dyn OriginalWorkKeeper> = admission.clone();
    let must_yield = || {
        if wanted {
            state.transcode.wanted_artwork_must_yield(&admission)
        } else {
            !state.transcode.fragment_worker_idle(&admission)
        }
    };
    let (png_pipeline, other_pipeline) = with_original_work_keeper(Arc::clone(&keeper), async {
        (pipeline("png").await, pipeline("jpeg").await)
    })
    .await;
    for candidate in jobs {
        let kind = match candidate.supported_payload() {
            Ok(JobPayload::ArtworkDerivative { spec, .. })
                if spec.pipeline
                    == *(if spec.format == "png" {
                        &png_pipeline
                    } else {
                        &other_pipeline
                    }) =>
            {
                if tokio::fs::File::open(state.artwork_dir.join(&spec.source_name))
                    .await
                    .is_err()
                {
                    continue;
                }
                JobKind::ArtworkDerivative
            }
            Ok(JobPayload::ArtifactHydrate {
                artifact_key,
                target_node_id,
            }) if artifact_key.starts_with("artwork:") && target_node_id == state.node_id => {
                JobKind::ArtifactHydrate
            }
            Ok(JobPayload::ArtifactVerify {
                artifact_key,
                target_node_id,
            }) if artifact_key.starts_with("artwork:") && target_node_id == state.node_id => {
                JobKind::ArtifactVerify
            }
            _ => continue,
        };
        if !authority.may_execute_job(kind).await || must_yield() {
            return Ok(Ran::Settled(false));
        }
        let now = now_ms();
        let Some((job, deadline)) = crate::background_jobs::claim_with_resolution(
            state.store.as_ref(),
            &candidate,
            ClaimJob {
                job_id: candidate.id.clone(),
                expected_revision: candidate.revision,
                node_id: state.node_id.clone(),
                boot_id: boot.into(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind,
                payload_version: 1,
                now_ms: now,
                dispatched_at_ms: now,
            },
        )
        .await?
        else {
            continue;
        };
        let active = crate::background_jobs::ActiveBackgroundJob::start(
            Arc::clone(&state.store),
            Arc::clone(authority),
            job.token
                .clone()
                .ok_or_else(|| StoreError::Task("artwork claim missing token".into()))?,
            deadline,
            kind,
        )
        .await?;
        let fence = active.fence();
        let cancel = fence.loss_token().child_token();
        let result = {
            let work = with_original_work_keeper(
                Arc::clone(&keeper),
                prepare(state, &job, &fence, &cancel),
            );
            tokio::pin!(work);
            loop {
                tokio::select! {
                    result = &mut work => break result,
                    () = tokio::time::sleep(Duration::from_millis(250)) => {
                        if must_yield() { cancel.cancel(); }
                    }
                }
            }
        };
        if let Ok(JobPayload::ArtworkDerivative { spec, .. }) = job.supported_payload() {
            if let Some(base) = filename(&spec) {
                if let Some((_, extension)) = base.rsplit_once('.') {
                    let staging = format!(".work-{}-{}.{}", job.id, job.fence, extension);
                    remove_derivative_temporary(&state.artwork_dir.join(DERIVED_DIR).join(staging))
                        .await;
                }
            }
        }
        let published = matches!(result, Ok(true));
        if !published {
            let interrupted = cancel.is_cancelled();
            if let (false, Err(error)) = (interrupted, &result) {
                tracing::warn!(job = job.id, %error, "artwork preparation failed");
            }
            // `yield_count` counts only attempts the store has compacted away,
            // so the hand-backs so far are read from the attempts themselves.
            let hand_back = match (&result, interrupted) {
                (Err(error), false) => error.hand_back_code(),
                _ => None,
            };
            let hand_backs = match hand_back {
                Some(code) => match state.store.job_attempts(&job.id).await {
                    Ok(attempts) => consecutive_hand_backs(&attempts, code),
                    Err(error) => {
                        tracing::warn!(job = job.id, %error, "artwork attempts unavailable");
                        0
                    }
                },
                None => 0,
            };
            let settlement = unpublished_settlement(
                &result,
                interrupted,
                (
                    &job.id,
                    job.failed_attempts,
                    hand_backs,
                    job.checkpoint.as_ref(),
                ),
                now_ms(),
            );
            if let Err(error) = fence.settle(settlement).await {
                tracing::warn!(%error, "artwork settlement unavailable");
            }
        }
        active.finish().await;
        // admission and the derive permit outlive all reads, writers and the
        // joined cancellation collector above.
        return Ok(Ran::Settled(published));
    }
    Ok(Ran::NothingHere)
}

#[cfg(test)]
pub(super) async fn run_one(state: &AppState) -> Result<bool, StoreError> {
    pass(state, &uuid::Uuid::new_v4().to_string(), &mut None).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(
        id: &str,
        removal_pending: bool,
    ) -> plurx_core::cluster::membership_types::ClusterNodeRecord {
        serde_json::from_value(serde_json::json!({
            "node_id": id, "hostname": id, "advertised_host": id, "raft_id": 1,
            "role": "voter", "is_voter": true, "is_leader": false, "reachable": true,
            "last_seen_at": 0, "removal_pending": removal_pending, "bounded_read_ready": true,
            "maintenance": false,
        }))
        .expect("node record")
    }

    fn peer(id: &str) -> plurx_core::cluster::membership_types::ActivityPeer {
        plurx_core::cluster::membership_types::ActivityPeer {
            node_id: id.into(),
            raft_id: 1,
            http_base: Some(format!("https://{id}.invalid")),
            reachable: true,
        }
    }

    /// A hydration waits, uncharged, only for a holder that is still a member
    /// and could not be asked: one the directory does not offer, or one that
    /// gave no answer. Holders that answered without the bytes, and a holder
    /// that left the cluster, are a verdict.
    #[test]
    fn only_a_member_holder_that_could_not_be_asked_is_unreachable() {
        let members = [member("holder", false), member("other", false)];
        let asked = |peers: &[&str], silent: &[&str]| PeersAsked {
            peers: peers.iter().map(|id| peer(id)).collect(),
            silent: silent
                .iter()
                .map(|id| format!("https://{id}.invalid"))
                .collect(),
        };
        assert!(
            unreachable_holder(&["holder"], &members, &asked(&["other"], &[])) == Some("holder"),
            "a member the directory does not offer is not serving"
        );
        assert!(
            unreachable_holder(
                &["holder"],
                &members,
                &asked(&["holder", "other"], &["holder"])
            ) == Some("holder"),
            "the holder gave no answer"
        );
        assert!(
            unreachable_holder(&["holder"], &members, &asked(&["holder", "other"], &[])).is_none(),
            "the holder answered without the bytes"
        );
        assert!(
            unreachable_holder(
                &["holder"],
                &members,
                &asked(&["holder", "other"], &["other"])
            )
            .is_none(),
            "a silent node that holds nothing does not matter"
        );
        assert!(
            unreachable_holder(&["holder"], &[member("holder", true)], &asked(&[], &[])).is_none(),
            "a holder being removed is not waited for"
        );
        assert!(
            unreachable_holder(&["gone"], &members, &asked(&["other"], &[])).is_none(),
            "a holder that left the cluster is not waited for"
        );
        assert!(unreachable_holder(&[], &members, &asked(&[], &[])).is_none());
    }

    /// An unreachable holder hands the job back under its own code without
    /// charging an attempt; a verdict on the work is still charged as
    /// `artwork_unavailable`, and an interrupted worker still yields.
    #[test]
    fn an_unreachable_holder_is_handed_back_uncharged() {
        use plurx_core::store::background_jobs::JobAttemptObservation;
        let attempt =
            |fence: i64, outcome: Option<&str>, code: Option<&str>| JobAttemptObservation {
                fence,
                node_id: "node".into(),
                started_at_ms: fence,
                finished_at_ms: outcome.map(|_| fence + 1),
                outcome: outcome.map(str::to_owned),
                error_code: code.map(str::to_owned),
            };
        let waited = |fence| attempt(fence, Some("yielded"), Some(HOLDER_UNREACHABLE));
        // Newest first, as the store returns them, the running attempt on top.
        let running = attempt(9, None, None);
        let history = [
            running.clone(),
            waited(8),
            waited(7),
            attempt(6, Some("yielded"), Some("worker_interrupted")),
            waited(5),
        ];
        assert_eq!(
            consecutive_hand_backs(std::slice::from_ref(&running), HOLDER_UNREACHABLE),
            0
        );
        assert_eq!(
            consecutive_hand_backs(&history, HOLDER_UNREACHABLE),
            2,
            "another outcome ends the run"
        );
        assert_eq!(
            consecutive_hand_backs(
                &[
                    running,
                    attempt(8, Some("retry"), Some("artwork_unavailable")),
                    waited(7)
                ],
                HOLDER_UNREACHABLE
            ),
            0
        );

        // The wait grows with the hand-backs: 5 s, 30 s, 2 min, then 10 min.
        let unreachable = Err(PrepareError::HolderUnreachable("holder".into()));
        let kept = serde_json::json!({"kept": 1});
        let mut waits = Vec::new();
        for hand_backs in 0..5 {
            let attempts = std::iter::once(attempt(99, None, None))
                .chain((0..hand_backs).map(|at| waited(98 - at)))
                .collect::<Vec<_>>();
            let job = (
                "job",
                0,
                consecutive_hand_backs(&attempts, HOLDER_UNREACHABLE),
                Some(&kept),
            );
            let JobSettlement::Yield {
                error_code,
                not_before_ms,
                checkpoint,
            } = unpublished_settlement(&unreachable, false, job, 1_000)
            else {
                panic!("an unreachable holder is handed back uncharged");
            };
            assert_eq!(error_code.as_deref(), Some("artwork_holder_unreachable"));
            assert_eq!(
                checkpoint,
                Some(serde_json::json!({"kept": 1, "waiting_for_node": "holder"})),
                "the row names the holder and keeps what its checkpoint held"
            );
            waits.push((not_before_ms - 1_000) / 1_000);
        }
        for (wait, floor) in waits.iter().zip([5, 30, 120, 600, 600]) {
            assert!(
                (floor..floor + floor / 5 + 1).contains(wait),
                "{waits:?}: {wait} s is not the {floor} s step"
            );
        }

        let job = ("job", 0, 0, None);
        for (verdict, code) in [
            (
                Err("artwork holders unavailable".into()),
                "artwork_unavailable",
            ),
            (Err("invalid artwork output".into()), "artwork_unavailable"),
            (Ok(false), "artwork_unavailable"),
            (Err(PrepareError::Store("busy".into())), "store_unavailable"),
            (Err(PrepareError::Cache("full".into())), "cache_unavailable"),
        ] {
            let charged = unpublished_settlement(&verdict, false, job, 1_000);
            assert!(
                matches!(&charged, JobSettlement::Retry { error_code, .. } if error_code == code),
                "{verdict:?}: {charged:?}"
            );
        }
        let interrupted = unpublished_settlement(&unreachable, true, job, 1_000);
        assert!(
            matches!(&interrupted, JobSettlement::Yield { error_code: Some(code), .. } if code == "worker_interrupted"),
            "{interrupted:?}"
        );
    }

    /// A hydration that asked no holder is handed back uncharged under its
    /// own code, with the hand-back wait and the job's checkpoint untouched.
    /// One with no node left to copy from is stopped, not failed.
    #[test]
    fn a_copy_that_asked_nobody_is_handed_back_and_one_with_no_holder_is_stopped() {
        let deferred = Err(PrepareError::CopyDeferred);
        let mut waits = Vec::new();
        for hand_backs in 0..4 {
            let JobSettlement::Yield {
                error_code,
                not_before_ms,
                checkpoint,
            } = unpublished_settlement(&deferred, false, ("job", 3, hand_backs, None), 1_000)
            else {
                panic!("a copy that asked nobody is handed back uncharged");
            };
            assert_eq!(error_code.as_deref(), Some("artwork_copy_deferred"));
            assert_eq!(checkpoint, None);
            waits.push((not_before_ms - 1_000) / 1_000);
        }
        for (wait, floor) in waits.iter().zip([5, 30, 120, 600]) {
            assert!(
                (floor..floor + floor / 5 + 1).contains(wait),
                "{waits:?}: {wait} s is not the {floor} s step"
            );
        }
        assert_eq!(
            PrepareError::CopyDeferred.hand_back_code(),
            Some("artwork_copy_deferred")
        );
        assert_eq!(
            PrepareError::HolderUnreachable("holder".into()).hand_back_code(),
            Some(HOLDER_UNREACHABLE)
        );
        assert_eq!(PrepareError::NotHeld.hand_back_code(), None);

        let stopped = unpublished_settlement(
            &Err(PrepareError::NotHeld),
            false,
            ("job", 0, 0, None),
            1_000,
        );
        assert!(
            matches!(&stopped, JobSettlement::Stop { error_code } if error_code == "artwork_not_held"),
            "{stopped:?}"
        );
    }

    /// Only "not found" is a peer's answer that it does not have the
    /// artwork. A peer that refuses the request for another reason (here
    /// authentication and capacity) has said nothing about it, and is
    /// reported with the peers that gave no answer.
    #[tokio::test]
    async fn only_not_found_is_a_peer_answering_without_the_artwork() {
        use axum::http::{StatusCode, Uri};
        // One listener stands for three peers, told apart by their base path.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let address = listener.local_addr().expect("address");
        let app = axum::Router::new().fallback(|uri: Uri| async move {
            match uri.path().split('/').nth(1) {
                Some("without") => StatusCode::NOT_FOUND,
                Some("unauthorized") => StatusCode::UNAUTHORIZED,
                _ => StatusCode::SERVICE_UNAVAILABLE,
            }
        });
        let client = reqwest::Client::new();
        let auth = plurx_core::cluster::membership_types::ArtworkPeerAuth {
            node_id: "node".into(),
            timestamp_ms: 0,
            signature: String::new(),
        };
        let peers =
            ["without", "unauthorized", "busy"].map(|peer| format!("http://{address}/{peer}"));
        let mut found = tokio::select! {
            served = axum::serve(listener, app) => panic!("the peers stopped: {served:?}"),
            found = fetch_peer_artwork_answers(&client, &peers, "variant-x", &auth, None) => found,
        };
        assert!(found.bytes.is_none());
        found.silent.sort();
        let mut unasked = peers[1..].to_vec();
        unasked.sort();
        assert_eq!(found.silent, unasked);
    }

    /// A holder that cannot open its file has not lost it. The asking peer is
    /// told so with something other than *not found*, and the verification of
    /// the row fails and runs again instead of retiring a good row.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_holder_that_cannot_read_its_bytes_keeps_its_row() {
        let state = super::super::tests::derivative_state();
        let source = "unreadable.png";
        super::super::tests::write_test_image(
            &state.artwork_dir.join(source),
            "color=c=blue:s=640x360",
            &["-frames:v", "1"],
        );
        let bytes = tokio::fs::read(state.artwork_dir.join(source))
            .await
            .expect("source");
        let spec = spec(Sha256::digest(&bytes).into(), ArtworkSize::W300, source)
            .await
            .expect("spec");
        let key = spec.artifact_key();
        drop(
            serve_derivative(&state, source, &HeaderMap::new(), ArtworkSize::W300)
                .await
                .expect("fallback"),
        );
        assert!(run_one(&state).await.expect("derivative"));
        let rows = || async {
            state
                .store
                .artwork_locations(&key, now_ms())
                .await
                .expect("locations")
        };
        let location = rows().await.remove(0);
        let name = location_filename(&location).expect("name");
        let ready = state.artwork_dir.join(DERIVED_DIR).join(&name);
        // A socket in the file's place refuses `open` for every user, root
        // included, which a permission bit does not. It is bound through a
        // short link to the directory, for the socket path limit.
        let short = tempfile::Builder::new()
            .prefix("s")
            .tempdir_in("/tmp")
            .expect("short directory");
        let link = short.path().join("d");
        std::os::unix::fs::symlink(state.artwork_dir.join(DERIVED_DIR), &link).expect("link");
        tokio::fs::remove_file(&ready).await.expect("clear");
        let _socket = std::os::unix::net::UnixListener::bind(link.join("s")).expect("socket");
        std::fs::rename(link.join("s"), &ready).expect("place the socket");
        state.artwork_fetch.forget(&name).await;

        let answer = serve_peer_variant(&state, &key, &HeaderMap::new()).await;
        assert!(
            matches!(answer, Err(ApiError::ServiceUnavailable(_))),
            "unreadable is not an answer about the artwork"
        );
        question_location(&state, &location).await;
        // The verification published nothing, so the pass reports no progress.
        assert!(!run_one(&state).await.expect("verification"));
        assert_eq!(rows().await.len(), 1, "the row stays");
    }

    /// The whole loop that grew Needs attention: a holder's location row
    /// outlives its bytes, the hot-copy producer trusts the row and makes a
    /// hydration, the holder answers that it does not have the bytes, the
    /// hydration fails, and the producer makes it again. The holder's answer
    /// now has its own row verified, which retires it; the producer then has
    /// no holder to trust, and a hydration already made is stopped, not
    /// failed.
    #[tokio::test]
    async fn a_holder_without_its_bytes_retires_its_row_and_the_hydration_is_not_made_again() {
        let state = super::super::tests::derivative_state();
        let source = "stale.png";
        super::super::tests::write_test_image(
            &state.artwork_dir.join(source),
            "color=c=red:s=640x360",
            &["-frames:v", "1"],
        );
        let bytes = tokio::fs::read(state.artwork_dir.join(source))
            .await
            .expect("source");
        let spec = spec(Sha256::digest(&bytes).into(), ArtworkSize::W300, source)
            .await
            .expect("spec");
        let key = spec.artifact_key();
        // A viewer's request has the variant derived and advertised here.
        drop(
            serve_derivative(&state, source, &HeaderMap::new(), ArtworkSize::W300)
                .await
                .expect("fallback"),
        );
        assert!(run_one(&state).await.expect("derivative"));
        let location = state
            .store
            .artwork_locations(&key, now_ms())
            .await
            .expect("locations")
            .remove(0);
        let hot = |state: &AppState| {
            let (store, artifact) = (Arc::clone(&state.store), format!("artwork:{key}"));
            async move {
                store
                    .hot_artifacts(now_ms())
                    .await
                    .expect("hot artifacts")
                    .into_iter()
                    .find(|hot| hot.artifact_key == artifact)
            }
        };
        assert_eq!(
            hot(&state).await.map(|hot| hot.holders),
            Some(vec![state.node_id.clone()]),
            "the producer trusts the row"
        );

        // The bytes go; the row stays, and a peer's hydration asks for them.
        let ready = state
            .artwork_dir
            .join(DERIVED_DIR)
            .join(location_filename(&location).expect("name"));
        tokio::fs::remove_file(&ready)
            .await
            .expect("lose the bytes");
        state
            .artwork_fetch
            .forget(&location_filename(&location).expect("name"))
            .await;
        let answer = serve_peer_variant(&state, &key, &HeaderMap::new()).await;
        assert!(
            matches!(answer, Err(ApiError::NotFound(_))),
            "the holder says it does not have it"
        );
        assert!(run_one(&state).await.expect("verification"));
        assert!(
            state
                .store
                .artwork_locations(&key, now_ms())
                .await
                .expect("locations")
                .is_empty(),
            "the false row is retired"
        );
        assert!(
            hot(&state).await.is_none(),
            "the producer has no holder to trust, so it makes no hydration"
        );

        // A hydration the producer made while the row stood ends cancelled.
        let (payload, digest) = plurx_core::store::background_jobs::hydration_identity(
            &format!("artwork:{key}"),
            &state.node_id,
        )
        .expect("identity");
        let now = now_ms();
        let id = uuid::Uuid::new_v4().to_string();
        let accepted = state
            .store
            .enqueue_job(plurx_core::store::background_jobs::EnqueueJob {
                id: id.clone(),
                payload,
                dedupe_key: format!("hydrate:{digest}"),
                priority: 0,
                not_before_ms: now,
                now_ms: now,
                request: plurx_core::store::background_jobs::JobRequest {
                    scope: "automatic:hot-copy".into(),
                    request_id: "a".repeat(64),
                    request_digest: "b".repeat(64),
                    consumer_kind: "hot_copy".into(),
                    consumer_ref: format!("artwork:{key}"),
                    target_node_id: Some(state.node_id.clone()),
                    deadline_ms: Some(now + 1_200_000),
                    retain_identity: false,
                },
            })
            .await
            .expect("enqueue");
        assert!(
            matches!(
                accepted,
                plurx_core::store::background_jobs::EnqueueOutcome::Accepted { .. }
            ),
            "{accepted:?}"
        );
        // Nothing was published, so the pass reports no progress.
        assert!(!run_one(&state).await.expect("hydration"));
        let job = state
            .store
            .background_job(&id)
            .await
            .expect("job")
            .expect("the hydration");
        assert_eq!(
            (
                job.state,
                job.last_error_code.as_deref(),
                job.failed_attempts
            ),
            (
                plurx_core::store::background_jobs::JobState::Cancelled,
                Some("artwork_not_held"),
                0
            ),
            "stopped with nothing to copy, not failed"
        );
    }

    /// A peer that cannot be reached is reported as silent, apart from one
    /// that answers without the artwork.
    #[tokio::test]
    async fn a_peer_that_does_not_answer_is_reported_silent() {
        let client = reqwest::Client::new();
        let auth = plurx_core::cluster::membership_types::ArtworkPeerAuth {
            node_id: "node".into(),
            timestamp_ms: 0,
            signature: String::new(),
        };
        // Nothing listens on the discard port of the loopback address.
        let peers = ["http://127.0.0.1:9".to_owned()];
        let found = fetch_peer_artwork_answers(&client, &peers, "variant-x", &auth, None).await;
        assert!(found.bytes.is_none());
        assert_eq!(found.silent, peers);
    }
    #[tokio::test]
    async fn a_renamed_but_unpublished_variant_cannot_be_served() {
        let state = super::super::tests::derivative_state();
        let source = "orphan.png";
        super::super::tests::write_test_image(
            &state.artwork_dir.join(source),
            "color=c=blue:s=640x360",
            &["-frames:v", "1"],
        );
        let bytes = tokio::fs::read(state.artwork_dir.join(source))
            .await
            .expect("source");
        let spec = spec(Sha256::digest(&bytes).into(), ArtworkSize::W300, source)
            .await
            .expect("spec");
        let root = ensure_derived_dir(&state.artwork_dir)
            .await
            .expect("directory");
        let name = filename(&spec).expect("name");
        tokio::fs::write(root.join(&name), b"uncommitted owner output")
            .await
            .expect("orphan");
        assert!(serve_local_variant(&state, &spec, &HeaderMap::new())
            .await
            .expect("lookup")
            .is_none());
        let response = serve_derivative(&state, source, &HeaderMap::new(), ArtworkSize::W300)
            .await
            .expect("fallback");
        assert_eq!(
            response.headers().get("x-plurx-artwork").expect("fallback"),
            "original-fallback"
        );
        drop(response);
        assert!(run_one(&state).await.expect("durable worker"));
        assert!(serve_local_variant(&state, &spec, &HeaderMap::new())
            .await
            .expect("published lookup")
            .is_some());
        // A rewritten inode must be checked against the committed digest,
        // quarantined, and refused even if a previous hit cached the proof.
        let location = state
            .store
            .artwork_locations(&spec.artifact_key(), now_ms())
            .await
            .expect("location")
            .remove(0);
        let ready_name = location_filename(&location).expect("ready name");
        assert_eq!(
            published_key(&ready_name),
            Some(spec.artifact_key().as_str())
        );
        super::super::tests::age_past_the_orphan_grace(&root.join(&ready_name)).await;
        let mut orphan = location.clone();
        orphan.blob_sha256 = "a".repeat(64);
        let orphan_name = location_filename(&orphan).expect("orphan name");
        tokio::fs::write(root.join(&orphan_name), b"abandoned generation")
            .await
            .expect("orphan");
        super::super::tests::age_past_the_orphan_grace(&root.join(&orphan_name)).await;
        let publishing = state
            .artwork_fetch
            .derive_permit()
            .await
            .expect("publishing");
        assert_eq!(
            sweep_derived_orphans(&state).await,
            0,
            "GC must exclude publication"
        );
        assert!(root.join(&orphan_name).exists());
        drop(publishing);
        assert_eq!(sweep_derived_orphans(&state).await, 1);
        assert!(root.join(&ready_name).exists(), "published bytes retained");
        assert!(
            !root.join(&orphan_name).exists(),
            "unpublished digest reclaimed"
        );
        plurx_core::fs_secure::atomic_write_child(&root, &ready_name, b"corrupt replacement")
            .await
            .expect("replace");
        assert!(serve_local_variant(&state, &spec, &HeaderMap::new())
            .await
            .expect("corrupt lookup")
            .is_none());
        assert!(!root.join(ready_name).exists());
    }

    /// Somebody is looking at a blank space until the poster is made, so it
    /// does not wait for the node to be idle: a title scan holds the heavy
    /// lane for hours, and another viewer's film for as long as it plays.
    #[tokio::test]
    async fn a_wanted_poster_is_made_beside_a_scan_and_a_playing_film() {
        use crate::admission::Priority;
        for playing in [false, true] {
            let state = super::super::tests::derivative_state();
            let source = "wanted.png";
            super::super::tests::write_test_image(
                &state.artwork_dir.join(source),
                "color=c=green:s=640x360",
                &["-frames:v", "1"],
            );
            drop(
                serve_derivative(&state, source, &HeaderMap::new(), ArtworkSize::W300)
                    .await
                    .expect("the request orders it"),
            );
            let budget = state.transcode.software_budget().await;
            let film = playing.then(|| {
                state
                    .transcode
                    .admissions()
                    .try_admit_software(budget, 1, Priority::Live)
                    .expect("a playing film")
            });
            let lane = state
                .transcode
                .background_heavy_gate()
                .try_acquire_owned()
                .expect("a scan");
            assert!(
                run_one(&state).await.expect("worker pass"),
                "playing={playing}: the poster waited for an idle node"
            );
            assert_eq!(
                state.transcode.test_software_threads_in_use(),
                usize::from(playing),
                "its thread is free again"
            );
            drop((lane, film));
        }
    }

    /// The current-thread runtime makes this exact: nothing runs between the
    /// drop and the first reading, so no reaper can have finished by then.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dropped_artwork_pass_keeps_its_cpu_claim_until_the_encoder_is_reaped() {
        let state = super::super::tests::derivative_state();
        let source = "abandoned.png";
        super::super::tests::write_test_image(
            &state.artwork_dir.join(source),
            "color=c=blue:s=640x360",
            &["-frames:v", "1"],
        );
        let fallback = serve_derivative(&state, source, &HeaderMap::new(), ArtworkSize::W300)
            .await
            .expect("fallback queues the derivative");
        drop(fallback);
        let dir = crate::test_tempdir().expect("directory");
        let program = dir.path().join("encoder");
        let announced = dir.path().join("pid");
        crate::write_test_executable(
            &program,
            format!(
                "#!/bin/sh\necho $$ > '{0}.tmp'\nmv '{0}.tmp' '{0}'\nexec sleep 300\n",
                announced.display()
            ),
            0o700,
        );
        assert_eq!(state.transcode.test_software_threads_in_use(), 0);
        let mut pass = Box::pin(DERIVATIVE_ENCODER.scope(
            program.to_str().expect("program").to_owned(),
            run_one(&state),
        ));
        tokio::time::timeout(Duration::from_secs(20), async {
            while !announced.exists() {
                tokio::select! {
                    result = &mut pass => panic!("the pass ended under its encoder: {result:?}"),
                    () = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
            }
        })
        .await
        .expect("the encoder started");
        let pid: i32 = std::fs::read_to_string(&announced)
            .expect("pid")
            .trim()
            .parse()
            .expect("number");
        assert_eq!(state.transcode.test_software_threads_in_use(), 1);
        drop(pass);
        assert_eq!(
            state.transcode.test_software_threads_in_use(),
            1,
            "the claim was released before the encoder was reaped"
        );
        tokio::time::timeout(Duration::from_secs(10), async {
            while state.transcode.test_software_threads_in_use() != 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the claim is released once the encoder is reaped");
        // An unreaped child, even a zombie, still answers signal 0.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "released after the reap");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn artwork_cancellation_reaps_the_encoder_before_returning() {
        let dir = crate::test_tempdir().expect("directory");
        let program = dir.path().join("encoder");
        let announced = dir.path().join("pid");
        crate::write_test_executable(
            &program,
            format!(
                "#!/bin/sh\necho $$ > '{}'\nexec sleep 300\n",
                announced.display()
            ),
            0o700,
        );
        let source = dir.path().join("source.png");
        tokio::fs::write(&source, b"source").await.expect("source");
        let identity = open_local_artwork(source.clone())
            .await
            .expect("identity")
            .identity;
        let cancel = CancellationToken::new();
        let coordinator = ArtworkCoordinator::new();
        let operation = generate_derivative_cancellable(
            &coordinator,
            DerivativeJob {
                runtime_cache: dir.path(),
                source_path: &source,
                source_name: "source.png",
                source_identity: identity,
                derived_dir: dir.path(),
                derived_name: "variant.png",
                size: ArtworkSize::W300,
            },
            program.to_str().expect("program"),
            Some(&cancel),
        );
        tokio::pin!(operation);
        let mut observed = false;
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                tokio::select! {
                    result = &mut operation => break result,
                    () = tokio::time::sleep(Duration::from_millis(10)) => {
                        if announced.exists() { observed = true; cancel.cancel(); }
                    }
                }
            }
        })
        .await
        .expect("bounded cancellation");
        assert!(observed);
        assert!(result.is_err());
        let pid: i32 = std::fs::read_to_string(announced)
            .expect("pid")
            .trim()
            .parse()
            .expect("number");
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "encoder must have exited"
        );
        assert!(!dir.path().join("variant.png").exists());
    }
}
