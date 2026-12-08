//! Background promotion of provisional (node-local) source proofs.
//!
//! A preparation binds its operation to this boot's local attestation of the
//! held source in milliseconds, so live cues start at once. This module then
//! hashes the same held object completely, one hash per node, and records the
//! digest beside the asset's revision key. The asset keeps its identity, and
//! a finished track becomes a durable stored track.
//!
//! The hash runs inside the existing source arbiter, exactly like a read
//! attestation ([`super::read_attestation::custodied_hash`]). Playback
//! pressure parks its prefix through the runtime's paused verifications and a
//! later pass resumes it. It stops when its operation fails, stops, moves to
//! a new epoch or loses this boot's binding, and on shutdown.
use super::{
    manager,
    read_attestation::{self, HashScope, Hashed, Work},
    runtime::{PausedVerification, SourceHash, VerifiedSource},
    AppState, StoreError, TranslationQuery,
};
use plurx_core::{
    domain::MediaFile,
    store::{
        subtitle_translation::SourceProofKind,
        subtitle_translation_publication::PromoteTranslationSource,
    },
};
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

/// The store admits at most 128 working assets; each has one promotion.
const MAX_PROMOTIONS: usize = 128;
/// A paused or failed hash waits this long before the next attempt, so a
/// playing root does not churn source leases every worker pass.
const RETRY_AFTER: Duration = Duration::from_secs(5);

/// One provisional asset waiting for its source's complete digest.
#[derive(Clone)]
pub(crate) struct Promotion {
    pub(crate) asset_id: String,
    pub(crate) operation_id: String,
    pub(crate) operation_epoch: i64,
    /// The asset's revision key: the held source's local key.
    pub(crate) revision_key: String,
    pub(crate) file: MediaFile,
    pub(crate) source: Arc<VerifiedSource>,
}

struct Running {
    source: Arc<VerifiedSource>,
    cancel: CancellationToken,
}

#[derive(Default)]
pub(crate) struct Promotions {
    queue: VecDeque<Promotion>,
    running: Option<Running>,
    retry_at: Option<Instant>,
}

impl super::Runtime {
    fn promotions(&self) -> std::sync::MutexGuard<'_, Promotions> {
        self.promotions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Queue the provisional asset a preparation just bound.
pub(super) fn enqueue(state: &AppState, promotion: Promotion) {
    let translation = &state.subtitle_models.translation;
    {
        let mut promotions = translation.promotions();
        promotions
            .queue
            .retain(|queued| queued.asset_id != promotion.asset_id);
        promotions.queue.push_back(promotion);
        while promotions.queue.len() > MAX_PROMOTIONS {
            promotions.queue.pop_front();
        }
    }
    translation.wake.notify_one();
}

fn forget(state: &AppState, asset_id: &str) {
    state
        .subtitle_models
        .translation
        .promotions()
        .queue
        .retain(|queued| queued.asset_id != asset_id);
}

/// Whether the asset still needs this promotion: its operation still names
/// it in the same epoch, has not failed or stopped, and this boot still
/// holds its local binding.
async fn wanted(state: &AppState, promotion: &Promotion) -> Result<bool, StoreError> {
    let Some(op) = super::manager::read(
        state,
        TranslationQuery::Operation {
            operation_id: promotion.operation_id.clone(),
        },
    )
    .await?
    .pop() else {
        return Ok(false);
    };
    if op["asset_id"] != promotion.asset_id.as_str()
        || manager::number(&op["operation_epoch"]) != Some(promotion.operation_epoch)
        || matches!(op["state"].as_str(), Some("failed" | "stopped"))
        || !op["content_sha256"].is_null()
    {
        return Ok(false);
    }
    Ok(manager::this_boot_binding(
        state,
        &promotion.asset_id,
        &promotion.operation_id,
        promotion.operation_epoch,
    )
    .await?
    .is_some_and(|(key, proof)| proof == SourceProofKind::Local && key == promotion.revision_key))
}

/// One promotion pass from the translation worker: drop promotions nobody
/// needs (cancelling their hash), promote assets whose source is hashed, and
/// start the next hash when the node's hash lane is free.
pub(super) async fn pass(state: &AppState) -> Result<(), StoreError> {
    let queued: Vec<Promotion> = state
        .subtitle_models
        .translation
        .promotions()
        .queue
        .iter()
        .cloned()
        .collect();
    let mut live = Vec::with_capacity(queued.len());
    for promotion in queued {
        if wanted(state, &promotion).await? {
            live.push(promotion);
        } else {
            forget(state, &promotion.asset_id);
        }
    }
    {
        let promotions = state.subtitle_models.translation.promotions();
        if let Some(running) = &promotions.running {
            if !live
                .iter()
                .any(|promotion| Arc::ptr_eq(&promotion.source, &running.source))
            {
                running.cancel.cancel();
            }
        }
    }
    for promotion in &live {
        if let Some(sha256) = promotion.source.content_sha256() {
            settle(state, promotion, sha256.to_owned()).await?;
        }
    }
    if let Some(next) = live
        .iter()
        .find(|promotion| promotion.source.content_sha256().is_none())
    {
        start(state, next).await;
    }
    Ok(())
}

/// Recheck that the path still names the attested object, then promote. A
/// source that changed under the attestation retires the asset instead.
async fn settle(state: &AppState, promotion: &Promotion, sha256: String) -> Result<(), StoreError> {
    match promotion
        .source
        .recheck(state, &promotion.file, &CancellationToken::new())
        .await
    {
        Ok(()) => {
            let promoted = state
                .store
                .promote_translation_source(PromoteTranslationSource {
                    asset_id: promotion.asset_id.clone(),
                    operation_id: promotion.operation_id.clone(),
                    node_id: state.node_id.clone(),
                    boot_id: state.subtitle_models.boot_id.clone(),
                    local_identity: super::artifacts::identity_key(promotion.source.identity()),
                    revision_key: promotion.revision_key.clone(),
                    sha256,
                    now_ms: crate::state::clock_ms(),
                })
                .await?;
            // A refused promotion lost its guards (epoch, binding, revision):
            // the operation has moved on and re-proves its own source.
            tracing::debug!(promoted, "provisional translation source promotion");
            forget(state, &promotion.asset_id);
            Ok(())
        }
        Err(StoreError::Task(reason)) if reason == "source_changed" => {
            discard(state, &promotion.source).await
        }
        // The recheck could not observe the source; the next pass retries.
        Err(_) => Ok(()),
    }
}

/// Retire every queued provisional asset attested on `source`: the object it
/// held is no longer the catalogued source, so no promotion may name it.
async fn discard(state: &AppState, source: &Arc<VerifiedSource>) -> Result<(), StoreError> {
    let assets: Vec<String> = {
        let mut promotions = state.subtitle_models.translation.promotions();
        let assets = promotions
            .queue
            .iter()
            .filter(|queued| Arc::ptr_eq(&queued.source, source))
            .map(|queued| queued.asset_id.clone())
            .collect();
        promotions
            .queue
            .retain(|queued| !Arc::ptr_eq(&queued.source, source));
        assets
    };
    for asset in assets {
        manager::discard_provisional(state, &asset).await?;
    }
    Ok(())
}

enum Outcome {
    Hashed(String),
    Paused,
    Changed,
    Failed,
}

/// Start the one background hash for `promotion`'s source when the hash lane,
/// a read-preparation slot and read-attestation admission are all free now.
async fn start(state: &AppState, promotion: &Promotion) {
    let translation = &state.subtitle_models.translation;
    {
        let promotions = translation.promotions();
        if promotions.running.is_some()
            || promotions
                .retry_at
                .is_some_and(|retry_at| retry_at > Instant::now())
        {
            return;
        }
    }
    let limits = state.transcode.read_attestation_limits().await;
    let Some(lane) = read_attestation::try_hash_lane() else {
        return;
    };
    let Some(slot) = translation.try_borrow_read_preparation_slot() else {
        return;
    };
    let Some(permit) = state.transcode.admit_read_attestation(limits) else {
        return;
    };
    let cancel = state.shutdown.child_token();
    {
        let mut promotions = translation.promotions();
        if promotions.running.is_some() {
            return;
        }
        promotions.running = Some(Running {
            source: Arc::clone(&promotion.source),
            cancel: cancel.clone(),
        });
    }
    let state = state.clone();
    let promotion = promotion.clone();
    tokio::spawn(async move {
        let scope = HashScope {
            store: Arc::clone(&state.store),
            transcode: Arc::clone(&state.transcode),
            node_id: state.node_id.clone(),
            resource: slot.resource(&state.node_id),
            file_id: promotion.file.id,
            source_size: promotion.source.revision().source_size,
            source_mtime: promotion.source.revision().source_mtime,
            limits,
            cancel,
            shutdown: state.shutdown.clone(),
        };
        let outcome = hash(&state, &promotion, scope, lane, permit).await;
        drop(slot);
        let translation = &state.subtitle_models.translation;
        {
            let mut promotions = translation.promotions();
            promotions.running = None;
            promotions.retry_at = matches!(outcome, Outcome::Paused | Outcome::Failed)
                .then(|| Instant::now() + RETRY_AFTER);
        }
        match outcome {
            Outcome::Hashed(sha256) => promotion.source.set_content_sha256(sha256),
            Outcome::Changed => {
                if let Err(error) = discard(&state, &promotion.source).await {
                    tracing::debug!(%error, "discarding a changed provisional source");
                }
            }
            Outcome::Paused | Outcome::Failed => {}
        }
        translation.wake.notify_one();
    });
}

/// Hash the held object of `promotion.source` to its end on an independent
/// file description, resuming a prefix parked for the same object.
async fn hash(
    state: &AppState,
    promotion: &Promotion,
    scope: HashScope,
    lane: tokio::sync::OwnedSemaphorePermit,
    permit: crate::admission::TranscodePermit,
) -> Outcome {
    let source = &promotion.source;
    let translation = &state.subtitle_models.translation;
    let work = match translation.resume_verification(source.revision()) {
        Some(parked) if parked.identity() == source.identity() => {
            let (fence, hash) = parked.into_parts();
            Work { fence, hash }
        }
        _ => match open(promotion).await {
            Some(work) => work,
            None => return changed_or_failed(state, promotion).await,
        },
    };
    match read_attestation::custodied_hash(scope, work, lane, permit).await {
        Hashed::Digest(sha256, _) => Outcome::Hashed(sha256),
        Hashed::Paused(work) => {
            translation.park_verification(PausedVerification::new(
                source.revision().clone(),
                work.fence,
                source.identity(),
                work.hash,
            ));
            Outcome::Paused
        }
        Hashed::Failed { changed: true } => Outcome::Changed,
        Hashed::Failed { changed: false } => Outcome::Failed,
    }
}

/// Hold the attested object again on its own file description: the held
/// fence's description is shared with decoders reading the same source.
async fn open(promotion: &Promotion) -> Option<Work> {
    let source = &promotion.source;
    let fence = tokio::time::timeout(
        Duration::from_secs(2),
        crate::fragment_index_cluster::open_source_playback_fence(
            &promotion.file,
            Some(source.object_version()),
        ),
    )
    .await
    .ok()?
    .ok()?;
    let identity = plurx_core::media_io::identity(&fence.handle).await.ok()?;
    if identity != source.identity() {
        return None;
    }
    let handle = fence.handle.try_clone().ok()?;
    let hash = plurx_core::media_io::slot()
        .await
        .run(move || SourceHash::new(handle, identity))
        .await
        .ok()?
        .ok()?;
    Some(Work { fence, hash })
}

async fn changed_or_failed(state: &AppState, promotion: &Promotion) -> Outcome {
    match promotion
        .source
        .recheck(state, &promotion.file, &CancellationToken::new())
        .await
    {
        Err(StoreError::Task(reason)) if reason == "source_changed" => Outcome::Changed,
        _ => Outcome::Failed,
    }
}

#[cfg(test)]
pub(super) fn queued(state: &AppState) -> Vec<String> {
    state
        .subtitle_models
        .translation
        .promotions()
        .queue
        .iter()
        .map(|queued| queued.asset_id.clone())
        .collect()
}
