//! Background promotion of provisional (node-local) source proofs.
//!
//! A preparation binds its operation to this boot's local attestation of the
//! held source in milliseconds, so live cues start at once. This module then
//! hashes the same held object completely, one hash per node, and records the
//! digest beside the asset's revision key. The asset keeps its identity, and
//! a finished track becomes a durable stored track.
//!
//! The store is the authority on what still needs promotion: every pass reads
//! this node and boot's unpromoted provisional bindings in one query
//! ([`TranslationQuery::Promotable`]). The in-memory queue only carries the
//! held source of each, so an entry dropped by cancellation, a same-boot
//! retry or a cleared queue is refilled from the store by re-holding the
//! catalogued source; a re-held object that is not the attested one retires
//! its asset. Demanded assets are hashed first.
//!
//! The hash runs inside the existing source arbiter, exactly like a read
//! attestation ([`super::read_attestation::custodied_hash`]), on its own
//! reserved lease slot. Playback pressure, a foreground read attestation
//! waiting for the node's hash lane, and cancellation park its prefix through
//! the runtime's paused verifications, and a later pass resumes it. A paused
//! or failed source moves to the back of the queue and backs off on its own,
//! so it never holds the others off.
use super::{
    manager,
    read_attestation::{self, HashScope, Hashed, Work},
    runtime::{self, PausedVerification, SourceHash, VerifiedSource},
    AppState, StoreError, TranslationQuery,
};
use plurx_core::{
    domain::MediaFile,
    store::{
        subtitle_translation::SourceRevision,
        subtitle_translation_publication::PromoteTranslationSource,
    },
};
use serde_json::Value;
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

/// Re-held sources per pass: each opens and stats the catalogued source.
const REFILLS_PER_PASS: usize = 8;
/// A hash yielded to playback or a reader resumes after this long.
const PAUSE_RETRY: Duration = Duration::from_secs(2);
/// The first retry after a failure; each further failure doubles it.
const FAILURE_RETRY: Duration = Duration::from_secs(5);
const MAX_RETRY: Duration = Duration::from_secs(300);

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

impl Promotion {
    fn local_identity(&self) -> String {
        super::artifacts::identity_key(self.source.identity())
    }
}

struct Entry {
    promotion: Promotion,
    demanded: bool,
}

struct Running {
    source: Arc<VerifiedSource>,
    cancel: CancellationToken,
}

#[derive(Clone, Copy)]
struct Backoff {
    retry_at: Instant,
    failures: u32,
}

#[derive(Default)]
pub(crate) struct Promotions {
    queue: VecDeque<Entry>,
    running: Option<Running>,
    /// Per asset: when its next hash or re-hold may start.
    backoff: HashMap<String, Backoff>,
}

impl Promotions {
    fn ready(&self, asset_id: &str, now: Instant) -> bool {
        self.backoff
            .get(asset_id)
            .is_none_or(|backoff| backoff.retry_at <= now)
    }

    /// Hold back every asset attested on `source` and move them to the back
    /// of the queue. A failure doubles its wait; a pause waits briefly.
    fn hold_back(&mut self, source: &Arc<VerifiedSource>, failed: bool) {
        let now = Instant::now();
        let mut back = VecDeque::new();
        let mut rest = VecDeque::with_capacity(self.queue.len());
        for entry in self.queue.drain(..) {
            if Arc::ptr_eq(&entry.promotion.source, source) {
                back.push_back(entry);
            } else {
                rest.push_back(entry);
            }
        }
        for entry in &back {
            let asset = entry.promotion.asset_id.clone();
            let failures = self.backoff.get(&asset).map_or(0, |b| b.failures);
            self.backoff.insert(asset, backoff(now, failures, failed));
        }
        rest.extend(back);
        self.queue = rest;
    }
}

fn backoff(now: Instant, failures: u32, failed: bool) -> Backoff {
    if !failed {
        return Backoff {
            retry_at: now + PAUSE_RETRY,
            failures,
        };
    }
    let wait = FAILURE_RETRY
        .saturating_mul(1_u32 << failures.min(6))
        .min(MAX_RETRY);
    Backoff {
        retry_at: now + wait,
        failures: failures.saturating_add(1),
    }
}

impl super::Runtime {
    fn promotions(&self) -> std::sync::MutexGuard<'_, Promotions> {
        self.promotions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Queue the provisional asset a preparation just bound. The next pass
/// bounds the queue to the store's promotable set, which the store caps at
/// its working assets, so nothing live is dropped here.
pub(super) fn enqueue(state: &AppState, promotion: Promotion) {
    let translation = &state.subtitle_models.translation;
    {
        let mut promotions = translation.promotions();
        promotions
            .queue
            .retain(|queued| queued.promotion.asset_id != promotion.asset_id);
        promotions.queue.push_back(Entry {
            promotion,
            demanded: true,
        });
    }
    translation.wake.notify_one();
}

fn forget(state: &AppState, asset_id: &str) {
    let mut promotions = state.subtitle_models.translation.promotions();
    promotions
        .queue
        .retain(|queued| queued.promotion.asset_id != asset_id);
    promotions.backoff.remove(asset_id);
}

/// One row of [`TranslationQuery::Promotable`].
struct Promotable {
    asset_id: String,
    operation_id: String,
    operation_epoch: i64,
    revision: SourceRevision,
    revision_key: String,
    local_identity: String,
    demanded: bool,
}

impl Promotable {
    fn parse(row: &Value) -> Option<Self> {
        Some(Self {
            asset_id: row["asset_id"].as_str()?.to_owned(),
            operation_id: row["operation_id"].as_str()?.to_owned(),
            operation_epoch: manager::number(&row["operation_epoch"])?,
            revision: serde_json::from_value(row["source"].clone()).ok()?,
            revision_key: row["source_sha256"].as_str()?.to_owned(),
            local_identity: row["local_identity"].as_str()?.to_owned(),
            demanded: row["demanded"].as_bool()?,
        })
    }

    /// Whether `promotion` is exactly this binding: the same asset, epoch,
    /// revision key and attested object.
    fn names(&self, promotion: &Promotion) -> bool {
        promotion.asset_id == self.asset_id
            && promotion.operation_id == self.operation_id
            && promotion.operation_epoch == self.operation_epoch
            && promotion.revision_key == self.revision_key
            && *promotion.source.revision() == self.revision
            && promotion.local_identity() == self.local_identity
    }
}

/// One promotion pass from the translation worker: align the queue with the
/// store's promotable set (cancelling a hash nobody needs and refilling what
/// the queue lost), promote assets whose source is hashed, and start the
/// next hash when the node's hash lane is free.
pub(super) async fn pass(state: &AppState) -> Result<(), StoreError> {
    let rows: Vec<Promotable> = manager::read(
        state,
        TranslationQuery::Promotable {
            node_id: state.node_id.clone(),
            boot_id: state.subtitle_models.boot_id.clone(),
        },
    )
    .await?
    .iter()
    .filter_map(Promotable::parse)
    .collect();
    let now = Instant::now();
    let missing: Vec<Promotable> = {
        let mut promotions = state.subtitle_models.translation.promotions();
        promotions
            .queue
            .retain(|entry| rows.iter().any(|row| row.names(&entry.promotion)));
        for entry in promotions.queue.iter_mut() {
            entry.demanded = rows
                .iter()
                .any(|row| row.demanded && row.names(&entry.promotion));
        }
        promotions
            .backoff
            .retain(|asset, _| rows.iter().any(|row| row.asset_id == *asset));
        if let Some(running) = &promotions.running {
            if !promotions
                .queue
                .iter()
                .any(|entry| Arc::ptr_eq(&entry.promotion.source, &running.source))
            {
                // Nobody needs this hash any more; it parks its prefix.
                running.cancel.cancel();
            }
        }
        let missing = rows
            .into_iter()
            .filter(|row| {
                promotions.ready(&row.asset_id, now)
                    && !promotions
                        .queue
                        .iter()
                        .any(|entry| row.names(&entry.promotion))
            })
            .take(REFILLS_PER_PASS)
            .collect();
        missing
    };
    for row in missing {
        refill(state, row).await;
    }
    let hashed: Vec<Promotion> = state
        .subtitle_models
        .translation
        .promotions()
        .queue
        .iter()
        .filter(|entry| entry.promotion.source.content_sha256().is_some())
        .map(|entry| entry.promotion.clone())
        .collect();
    for promotion in hashed {
        if let Some(sha256) = promotion.source.content_sha256() {
            if let Err(error) = settle(state, &promotion, sha256.to_owned()).await {
                tracing::warn!(%error, "provisional translation source promotion deferred");
            }
        }
    }
    start_next(state).await;
    Ok(())
}

/// Hold the catalogued source of a promotable binding the queue lost. The
/// same object yields the same local key; another object at the path, or a
/// new catalogue revision, means the attested object is gone.
async fn refill(state: &AppState, row: Promotable) {
    match hold(state, &row).await {
        Ok(Some((file, source))) => {
            let mut promotions = state.subtitle_models.translation.promotions();
            promotions
                .queue
                .retain(|queued| queued.promotion.asset_id != row.asset_id);
            promotions.queue.push_back(Entry {
                promotion: Promotion {
                    asset_id: row.asset_id,
                    operation_id: row.operation_id,
                    operation_epoch: row.operation_epoch,
                    revision_key: row.revision_key,
                    file,
                    source,
                },
                demanded: row.demanded,
            });
        }
        Ok(None) => retire(state, &row.asset_id).await,
        Err(StoreError::Task(reason)) if reason == "source_changed" => {
            retire(state, &row.asset_id).await
        }
        Err(error) => {
            tracing::debug!(%error, "provisional translation source not held yet");
            let mut promotions = state.subtitle_models.translation.promotions();
            let failures = promotions
                .backoff
                .get(&row.asset_id)
                .map_or(0, |b| b.failures);
            promotions
                .backoff
                .insert(row.asset_id, backoff(Instant::now(), failures, true));
        }
    }
}

async fn hold(
    state: &AppState,
    row: &Promotable,
) -> Result<Option<(MediaFile, Arc<VerifiedSource>)>, StoreError> {
    let file = tokio::time::timeout(
        Duration::from_secs(2),
        state.store.get_file(row.revision.file_id),
    )
    .await
    .map_err(|_| StoreError::Task("worker_source_unavailable".into()))??
    .ok_or_else(|| StoreError::Task("source_changed".into()))?;
    let translation = &state.subtitle_models.translation;
    if let Some(held) = translation.cached(&file).await {
        if held.local_key() == row.revision_key && *held.revision() == row.revision {
            return Ok(Some((file, held)));
        }
    }
    let held =
        runtime::hold_local_source(state, &file, &row.revision, &CancellationToken::new()).await?;
    if held.local_key() != row.revision_key {
        return Ok(None);
    }
    let held = Arc::new(held);
    translation.remember(Arc::clone(&held)).await;
    Ok(Some((file, held)))
}

/// Retire one provisional asset whose attested object is gone.
async fn retire(state: &AppState, asset_id: &str) {
    forget(state, asset_id);
    if let Err(error) = manager::discard_provisional(state, asset_id).await {
        tracing::warn!(%error, "retiring a changed provisional translation source");
    }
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
                    local_identity: promotion.local_identity(),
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
            discard(state, &promotion.source).await;
            Ok(())
        }
        // The recheck could not observe the source; retry it later.
        Err(_) => {
            state
                .subtitle_models
                .translation
                .promotions()
                .hold_back(&promotion.source, true);
            Ok(())
        }
    }
}

/// Retire every queued provisional asset attested on `source`: the object it
/// held is no longer the catalogued source, so no promotion may name it.
async fn discard(state: &AppState, source: &Arc<VerifiedSource>) {
    let assets: Vec<String> = state
        .subtitle_models
        .translation
        .promotions()
        .queue
        .iter()
        .filter(|queued| Arc::ptr_eq(&queued.promotion.source, source))
        .map(|queued| queued.promotion.asset_id.clone())
        .collect();
    for asset in assets {
        retire(state, &asset).await;
    }
}

/// The next source to hash: demanded assets first, then the rest, each in
/// queue order (paused and failed sources were moved to the back).
fn next(promotions: &Promotions) -> Option<Promotion> {
    let now = Instant::now();
    let ready = |entry: &&Entry| {
        entry.promotion.source.content_sha256().is_none()
            && promotions.ready(&entry.promotion.asset_id, now)
    };
    promotions
        .queue
        .iter()
        .filter(|entry| entry.demanded)
        .find(ready)
        .or_else(|| promotions.queue.iter().find(ready))
        .map(|entry| entry.promotion.clone())
}

enum Outcome {
    Hashed(String),
    Paused,
    Changed,
    Failed,
}

/// Start the one background hash when no foreground reader waits for the
/// hash lane and the lane and read-attestation admission are free now.
async fn start_next(state: &AppState) {
    let translation = &state.subtitle_models.translation;
    let yield_to = translation.reads.reader_waiting();
    if yield_to.waiting() {
        return;
    }
    let promotion = {
        let promotions = translation.promotions();
        if promotions.running.is_some() {
            return;
        }
        match next(&promotions) {
            Some(promotion) => promotion,
            None => return,
        }
    };
    let limits = state.transcode.read_attestation_limits().await;
    let Some(lane) = read_attestation::try_hash_lane() else {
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
    tokio::spawn(async move {
        let scope = HashScope {
            store: Arc::clone(&state.store),
            transcode: Arc::clone(&state.transcode),
            node_id: state.node_id.clone(),
            resource: read_attestation::promotion_resource(&state.node_id),
            file_id: promotion.file.id,
            source_size: promotion.source.revision().source_size,
            source_mtime: promotion.source.revision().source_mtime,
            limits,
            cancel,
            shutdown: state.shutdown.clone(),
            yield_to: Some(yield_to),
        };
        let outcome = hash(&state, &promotion, scope, lane, permit).await;
        let translation = &state.subtitle_models.translation;
        {
            let mut promotions = translation.promotions();
            promotions.running = None;
            match &outcome {
                Outcome::Paused => promotions.hold_back(&promotion.source, false),
                Outcome::Failed => promotions.hold_back(&promotion.source, true),
                Outcome::Hashed(_) | Outcome::Changed => {}
            }
        }
        match outcome {
            Outcome::Hashed(sha256) => promotion.source.set_content_sha256(sha256),
            Outcome::Changed => discard(&state, &promotion.source).await,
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

/// Why the attested object could not be held again: the recheck reopens the
/// path without expecting its version, so a replaced path is a change, not a
/// source a later pass would retry forever.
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
        .map(|queued| queued.promotion.asset_id.clone())
        .collect()
}

/// Drop the in-memory queue, as a lost entry would be.
#[cfg(test)]
pub(super) fn clear(state: &AppState) {
    let mut promotions = state.subtitle_models.translation.promotions();
    promotions.queue.clear();
    promotions.backoff.clear();
}

#[cfg(test)]
pub(super) fn running(state: &AppState) -> bool {
    state
        .subtitle_models
        .translation
        .promotions()
        .running
        .is_some()
}
