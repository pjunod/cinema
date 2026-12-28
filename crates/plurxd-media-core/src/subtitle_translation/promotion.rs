//! Background promotion of provisional (node-local) source proofs, and the
//! re-proof of a resumed asset's recorded digest.
//!
//! A preparation binds its operation to this boot's local attestation of the
//! held source in milliseconds, so live cues start at once. This module then
//! hashes the same held object completely, one hash per node, and records the
//! digest beside the asset's revision key. The asset keeps its identity, and
//! a finished track becomes a durable stored track.
//!
//! An asset that already records a complete digest (a promoted provisional
//! asset, or a full-digest one) is resumed the same way after a restart: the
//! preparation binds this boot's attestation as an unconfirmed binding, and
//! this lane re-proves the recorded digest (`Promotion::expected`). The store
//! confirms the binding when the digests match and otherwise retires the
//! asset; until then no core this boot publishes reaches a durable product.
//!
//! The store is the authority on what still needs hashing: every pass reads
//! this node and boot's unpromoted provisional and unconfirmed bindings in
//! one query ([`TranslationQuery::Promotable`], with the store's own guards).
//! The in-memory queue only carries the held source of each, so an entry
//! dropped by cancellation, a same-boot retry or a cleared queue is refilled
//! from the store by re-holding the catalogued source; a re-held object that
//! is not the attested one retires its provisional asset, or settles an
//! unconfirmed binding as gone.
//!
//! The hash runs inside the existing source arbiter, exactly like a read
//! attestation ([`super::read_attestation::custodied_hash`]), on its own
//! reserved lease slot. Playback pressure, a viewer waiting for a job or an
//! analysis on the same disk (captions on another title included), a foreground read attestation
//! waiting for the node's hash lane, a demanded promotion waiting behind an
//! undemanded one, and cancellation park its prefix in promotion's own
//! parked prefixes, which other verifications never evict. Selection:
//!
//! - demanded assets first, and no undemanded hash starts while a demanded
//!   one waits out a pause, unless a viewer's stream or captions are what it
//!   waits for: that can last a whole film, and concerns only its own disk;
//! - within that, the source with the longest parked prefix, so a paused
//!   hash resumes instead of starting another from zero;
//! - a paused source keeps its place; only a failed source moves to the back
//!   of the queue, with its own doubling backoff, so it never starves others.
use super::{
    manager,
    read_attestation::{self, HashScope, Hashed, Work, YieldSignal},
    runtime::{self, PausedVerification, SourceHash, VerifiedSource},
    LocalWorker, StoreError, TranslationQuery, WorkerBoot,
};
use plurx_core::{
    domain::MediaFile,
    store::{
        subtitle_translation::SourceRevision,
        subtitle_translation_publication::{ConfirmTranslationSource, PromoteTranslationSource},
        Store,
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
/// Parked promotion prefixes. Each holds an open source description; when
/// full, the shortest prefix is dropped, never a longer one.
const MAX_PARKED: usize = 8;
/// A hash yielded to playback or a reader resumes after this long.
const PAUSE_RETRY: Duration = Duration::from_secs(2);
/// The first retry after a failure; each further failure doubles it.
const FAILURE_RETRY: Duration = Duration::from_secs(5);
const MAX_RETRY: Duration = Duration::from_secs(300);

/// One asset waiting for its held source's complete digest.
#[derive(Clone)]
pub(crate) struct Promotion {
    pub(crate) asset_id: String,
    pub(crate) operation_id: String,
    pub(crate) operation_epoch: i64,
    /// The asset's key: the held source's local key for a provisional asset;
    /// for a re-proof the asset's own key (an earlier boot's local key, or
    /// the digest of a full-digest asset).
    pub(crate) revision_key: String,
    /// The complete digest the asset already records, which the re-proof of
    /// an unconfirmed binding must reproduce; absent for a promotion.
    pub(crate) expected: Option<String>,
    pub(crate) file: MediaFile,
    pub(crate) source: Arc<VerifiedSource>,
}

impl Promotion {
    fn local_identity(&self) -> String {
        super::artifacts::identity_key(self.source.identity())
    }
    fn target(&self) -> Target {
        Target {
            asset_id: self.asset_id.clone(),
            operation_id: self.operation_id.clone(),
            revision_key: self.revision_key.clone(),
            local_identity: self.local_identity(),
            reproof: self.expected.is_some(),
        }
    }
}

/// The asset of one queued hash, as retiring or releasing it names it.
struct Target {
    asset_id: String,
    operation_id: String,
    revision_key: String,
    local_identity: String,
    /// An unconfirmed binding's re-proof, not a provisional promotion.
    reproof: bool,
}

struct Entry {
    promotion: Promotion,
    demanded: bool,
}

struct Running {
    source: Arc<VerifiedSource>,
    cancel: CancellationToken,
    demanded: bool,
}

/// What promotion reaches beyond its own queue: the catalog and store, this
/// node's translation runtime, and the node and boot that attested.
#[derive(Clone, Copy)]
struct Scope<'a> {
    store: &'a dyn Store,
    translation: &'a super::Runtime,
    boot: WorkerBoot<'a>,
}

impl<'a> Scope<'a> {
    fn of(worker: &'a LocalWorker<'_>) -> Self {
        Self {
            store: worker.store.as_ref(),
            translation: &worker.models.translation,
            boot: worker.boot(),
        }
    }
}

/// The owned handles a background hash keeps once the pass that started it
/// has returned.
struct Owned {
    store: Arc<dyn Store>,
    models: Arc<crate::subtitle_models::Runtime>,
    node_id: String,
}

impl Owned {
    fn scope(&self) -> Scope<'_> {
        Scope {
            store: self.store.as_ref(),
            translation: &self.models.translation,
            boot: WorkerBoot {
                node_id: &self.node_id,
                boot_id: &self.models.boot_id,
            },
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Backoff {
    retry_at: Instant,
    failures: u32,
    /// A pause (pressure, a waiting reader), not a failure or a viewer's
    /// work on the source's disk.
    paused: bool,
}

pub(crate) struct Promotions {
    queue: VecDeque<Entry>,
    running: Option<Running>,
    /// Per asset: when its next hash or re-hold may start.
    backoff: HashMap<String, Backoff>,
    /// Prefixes of paused promotion hashes, resumed by the next hash of the
    /// same held object.
    parked: Vec<PausedVerification>,
    /// Asks a running undemanded hash to yield to a demanded one.
    demand_yield: Arc<YieldSignal>,
}

impl Default for Promotions {
    fn default() -> Self {
        Self {
            queue: VecDeque::new(),
            running: None,
            backoff: HashMap::new(),
            parked: Vec::new(),
            demand_yield: Arc::new(YieldSignal::new()),
        }
    }
}

impl Promotions {
    fn ready(&self, asset_id: &str, now: Instant) -> bool {
        self.backoff
            .get(asset_id)
            .is_none_or(|backoff| backoff.retry_at <= now)
    }

    /// Hold back every asset attested on `source`. A failure doubles its wait
    /// and moves it to the back of the queue; a pause waits briefly and keeps
    /// its place, so its parked prefix is resumed first.
    fn hold_back(&mut self, source: &Arc<VerifiedSource>, failed: bool) {
        self.hold(source, |now, failures| backoff(now, failures, failed));
        if failed {
            let (back, rest): (VecDeque<Entry>, VecDeque<Entry>) = self
                .queue
                .drain(..)
                .partition(|entry| Arc::ptr_eq(&entry.promotion.source, source));
            self.queue = rest;
            self.queue.extend(back);
        }
    }

    /// Hold back every asset on `source` while a viewer's stream or work wants
    /// its disk.
    /// Watching a title with captions can last the whole film, so unlike a
    /// pause this never keeps the hash of a title on another disk waiting.
    fn leave_to_viewer(&mut self, source: &Arc<VerifiedSource>) {
        self.hold(source, |now, failures| Backoff {
            paused: false,
            ..backoff(now, failures, false)
        });
    }

    fn hold(&mut self, source: &Arc<VerifiedSource>, until: impl Fn(Instant, u32) -> Backoff) {
        let now = Instant::now();
        let assets: Vec<String> = self
            .queue
            .iter()
            .filter(|entry| Arc::ptr_eq(&entry.promotion.source, source))
            .map(|entry| entry.promotion.asset_id.clone())
            .collect();
        for asset in assets {
            let failures = self.backoff.get(&asset).map_or(0, |b| b.failures);
            self.backoff.insert(asset, until(now, failures));
        }
    }

    /// The parked prefix of `source`'s held object, if any.
    fn parked_bytes(&self, source: &VerifiedSource) -> u64 {
        self.parked
            .iter()
            .find(|parked| {
                parked.revision() == source.revision() && parked.identity() == source.identity()
            })
            .map_or(0, PausedVerification::hashed_bytes)
    }

    fn take_parked(&mut self, source: &VerifiedSource) -> Option<PausedVerification> {
        let index = self.parked.iter().position(|parked| {
            parked.revision() == source.revision() && parked.identity() == source.identity()
        })?;
        Some(self.parked.swap_remove(index))
    }

    /// Keep a paused prefix. A shorter prefix of the same revision never
    /// replaces a longer one, and when full the shortest prefix goes.
    fn park(&mut self, paused: PausedVerification) {
        if let Some(index) = self
            .parked
            .iter()
            .position(|parked| parked.revision() == paused.revision())
        {
            if self.parked[index].identity() == paused.identity()
                && self.parked[index].hashed_bytes() >= paused.hashed_bytes()
            {
                return;
            }
            self.parked.swap_remove(index);
        }
        self.parked.push(paused);
        while self.parked.len() > MAX_PARKED {
            let shortest = self
                .parked
                .iter()
                .enumerate()
                .min_by_key(|(_, parked)| parked.hashed_bytes())
                .map(|(index, _)| index)
                .expect("a full parked set");
            self.parked.swap_remove(shortest);
        }
    }

    /// The selection facts of every queued entry, in queue order.
    fn candidates(&self) -> Vec<Candidate> {
        let running = self.running.as_ref().map(|running| &running.source);
        self.queue
            .iter()
            .map(|entry| Candidate {
                demanded: entry.demanded,
                hashed: entry.promotion.source.content_sha256().is_some(),
                running: running.is_some_and(|source| Arc::ptr_eq(source, &entry.promotion.source)),
                backoff: self.backoff.get(&entry.promotion.asset_id).copied(),
                parked: self.parked_bytes(&entry.promotion.source),
            })
            .collect()
    }
}

fn backoff(now: Instant, failures: u32, failed: bool) -> Backoff {
    if !failed {
        return Backoff {
            retry_at: now + PAUSE_RETRY,
            failures,
            paused: true,
        };
    }
    let wait = FAILURE_RETRY
        .saturating_mul(1_u32 << failures.min(6))
        .min(MAX_RETRY);
    Backoff {
        retry_at: now + wait,
        failures: failures.saturating_add(1),
        paused: false,
    }
}

/// What selection knows about one queued entry.
#[derive(Clone, Copy, Debug, Default)]
struct Candidate {
    demanded: bool,
    /// Its source's complete digest is known; only settlement remains.
    hashed: bool,
    /// Its source is the one being hashed now.
    running: bool,
    backoff: Option<Backoff>,
    /// Bytes of its source's parked prefix.
    parked: u64,
}

impl Candidate {
    fn ready(&self, now: Instant) -> bool {
        !self.hashed && !self.running && self.backoff.is_none_or(|b| b.retry_at <= now)
    }
    fn pausing(&self, now: Instant) -> bool {
        !self.hashed && self.backoff.is_some_and(|b| b.paused && b.retry_at > now)
    }
}

/// The entry to hash next: demanded before undemanded, then the longest
/// parked prefix, then queue order. While a demanded entry waits out a pause,
/// nothing undemanded starts.
fn choose(candidates: &[Candidate], now: Instant) -> Option<usize> {
    let demanded_waiting = candidates
        .iter()
        .any(|candidate| candidate.demanded && candidate.pausing(now));
    let (index, best) = candidates
        .iter()
        .enumerate()
        .filter(|(_, candidate)| candidate.ready(now))
        .min_by_key(|(index, candidate)| {
            (
                !candidate.demanded,
                std::cmp::Reverse(candidate.parked),
                *index,
            )
        })?;
    (best.demanded || !demanded_waiting).then_some(index)
}

/// Whether a running undemanded hash should yield: a demanded entry of
/// another source is ready to start.
fn demand_waits(running_demanded: bool, candidates: &[Candidate], now: Instant) -> bool {
    !running_demanded
        && candidates
            .iter()
            .any(|candidate| candidate.demanded && candidate.ready(now))
}

impl super::Runtime {
    fn promotions(&self) -> std::sync::MutexGuard<'_, Promotions> {
        self.promotions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Queue the asset a preparation just bound: provisional, or unconfirmed on
/// a recorded digest. The next pass bounds the queue to the store's
/// promotable set, which the store caps at its working assets, so nothing
/// live is dropped here.
pub(super) fn enqueue(translation: &super::Runtime, promotion: Promotion) {
    {
        let mut promotions = translation.promotions();
        if let Some(entry) = promotions
            .queue
            .iter_mut()
            .find(|queued| queued.promotion.asset_id == promotion.asset_id)
        {
            entry.promotion = promotion;
        } else {
            promotions.queue.push_back(Entry {
                promotion,
                demanded: true,
            });
        }
    }
    translation.wake.notify_one();
}

fn forget(translation: &super::Runtime, asset_id: &str) {
    let mut promotions = translation.promotions();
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
    /// The recorded digest an unconfirmed binding's re-proof must reproduce.
    expected: Option<String>,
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
            expected: match &row["expected_sha256"] {
                Value::Null => None,
                expected => Some(expected.as_str()?.to_owned()),
            },
            demanded: row["demanded"].as_bool()?,
        })
    }

    /// Whether `promotion` is exactly this binding: the same asset, epoch,
    /// key, expected digest and attested object.
    fn names(&self, promotion: &Promotion) -> bool {
        promotion.asset_id == self.asset_id
            && promotion.operation_id == self.operation_id
            && promotion.operation_epoch == self.operation_epoch
            && promotion.revision_key == self.revision_key
            && promotion.expected == self.expected
            && *promotion.source.revision() == self.revision
            && promotion.local_identity() == self.local_identity
    }

    fn target(&self) -> Target {
        Target {
            asset_id: self.asset_id.clone(),
            operation_id: self.operation_id.clone(),
            revision_key: self.revision_key.clone(),
            local_identity: self.local_identity.clone(),
            reproof: self.expected.is_some(),
        }
    }

    /// Whether `held` is the object this binding attested. A provisional
    /// binding's key is this boot's local key of that object; an unconfirmed
    /// binding keeps the asset's key, so its object is named by identity.
    fn attested(&self, held: &VerifiedSource) -> bool {
        *held.revision() == self.revision
            && if self.expected.is_some() {
                super::artifacts::identity_key(held.identity()) == self.local_identity
            } else {
                held.local_key() == self.revision_key
            }
    }
}

/// One promotion pass from the translation worker: align the queue with the
/// store's promotable set (refilling what the queue lost and cancelling a
/// hash nobody needs), promote assets whose source is hashed, ask a running
/// undemanded hash to yield to a demanded one, and start the next hash when
/// the node's hash lane is free.
pub(super) async fn pass(worker: &LocalWorker<'_>) -> Result<(), StoreError> {
    let scope = Scope::of(worker);
    let rows: Vec<Promotable> = manager::read(
        scope.store,
        TranslationQuery::Promotable {
            node_id: scope.boot.node_id.to_owned(),
            boot_id: scope.boot.boot_id.to_owned(),
        },
    )
    .await?
    .iter()
    .filter_map(Promotable::parse)
    .collect();
    // A node binds one asset in several epochs; the rows of one asset are
    // adjacent, the current epoch's first, and one hash settles them all.
    let mut rows = rows;
    rows.dedup_by(|later, earlier| later.asset_id == earlier.asset_id);
    let now = Instant::now();
    let missing: Vec<Promotable> = {
        let mut promotions = scope.translation.promotions();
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
        refill(scope, row).await;
    }
    {
        let mut promotions = scope.translation.promotions();
        let Promotions {
            queue,
            running,
            parked,
            ..
        } = &mut *promotions;
        // A prefix of an object nobody promotes any more is dropped.
        parked.retain(|prefix| {
            queue.iter().any(|entry| {
                prefix.revision() == entry.promotion.source.revision()
                    && prefix.identity() == entry.promotion.source.identity()
            })
        });
        if let Some(running) = running {
            if !queue
                .iter()
                .any(|entry| Arc::ptr_eq(&entry.promotion.source, &running.source))
            {
                // Nobody needs this hash any more; it parks its prefix.
                running.cancel.cancel();
            }
        }
    }
    let hashed: Vec<Promotion> = {
        let promotions = scope.translation.promotions();
        promotions
            .queue
            .iter()
            .filter(|entry| {
                entry.promotion.source.content_sha256().is_some()
                    && promotions.ready(&entry.promotion.asset_id, now)
            })
            .map(|entry| entry.promotion.clone())
            .collect()
    };
    for promotion in hashed {
        if let Some(sha256) = promotion.source.content_sha256() {
            if let Err(error) = settle(scope, &promotion, sha256.to_owned()).await {
                tracing::warn!(%error, "translation source promotion or re-proof deferred");
            }
        }
    }
    leave_to_viewers(scope).await;
    {
        let promotions = scope.translation.promotions();
        if let Some(running) = &promotions.running {
            if demand_waits(running.demanded, &promotions.candidates(), Instant::now()) {
                promotions.demand_yield.signal();
            }
        }
    }
    start_next(worker).await;
    Ok(())
}

/// Hold back the entries that could start now but whose disk a viewer's work
/// wants: one read for all of them, since this runs ahead of that work. While
/// a hash runs, also those whose disk a stream reads: they would displace it
/// only to be refused.
async fn leave_to_viewers(scope: Scope<'_>) {
    let (startable, running): (Vec<(i64, Arc<VerifiedSource>)>, bool) = {
        let promotions = scope.translation.promotions();
        let running = promotions.running.as_ref().map(|running| running.demanded);
        let now = Instant::now();
        let startable = promotions
            .candidates()
            .iter()
            .zip(&promotions.queue)
            .filter(|(candidate, _)| {
                candidate.ready(now)
                    && match running {
                        None => true,
                        // Only a demanded entry can displace a running hash.
                        Some(demanded) => !demanded && candidate.demanded,
                    }
            })
            .map(|(_, entry)| (entry.promotion.file.id, Arc::clone(&entry.promotion.source)))
            .collect();
        (startable, running.is_some())
    };
    if startable.is_empty() {
        return;
    }
    let mut files: Vec<i64> = startable.iter().map(|(file, _)| *file).collect();
    files.sort_unstable();
    files.dedup();
    let now = crate::clock::clock_ms();
    let mut wanted = scope
        .store
        .files_viewers_wait_for(files.clone(), now)
        .await
        .unwrap_or_else(|_| files.clone());
    if running {
        for file in files {
            if !wanted.contains(&file)
                && scope
                    .store
                    .foreground_source_pressure(file, now)
                    .await
                    .unwrap_or(true)
            {
                wanted.push(file);
            }
        }
    }
    let mut promotions = scope.translation.promotions();
    for (file, source) in &startable {
        if wanted.contains(file) {
            promotions.leave_to_viewer(source);
        }
    }
}

/// Hold the catalogued source of a promotable binding the queue lost. The
/// same object yields the same local key; another object at the path, or a
/// new catalogue revision, means the attested object is gone.
async fn refill(scope: Scope<'_>, row: Promotable) {
    match hold(scope, &row).await {
        Ok(Some((file, source))) => {
            let mut promotions = scope.translation.promotions();
            promotions
                .queue
                .retain(|queued| queued.promotion.asset_id != row.asset_id);
            promotions.queue.push_back(Entry {
                promotion: Promotion {
                    asset_id: row.asset_id,
                    operation_id: row.operation_id,
                    operation_epoch: row.operation_epoch,
                    revision_key: row.revision_key,
                    expected: row.expected,
                    file,
                    source,
                },
                demanded: row.demanded,
            });
        }
        Ok(None) => retire(scope, &row.target()).await,
        Err(StoreError::Task(reason)) if reason == "source_changed" => {
            retire(scope, &row.target()).await
        }
        Err(error) => {
            tracing::debug!(%error, "provisional translation source not held yet");
            let mut promotions = scope.translation.promotions();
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
    scope: Scope<'_>,
    row: &Promotable,
) -> Result<Option<(MediaFile, Arc<VerifiedSource>)>, StoreError> {
    let file = tokio::time::timeout(
        Duration::from_secs(2),
        scope.store.get_file(row.revision.file_id),
    )
    .await
    .map_err(|_| StoreError::Task("worker_source_unavailable".into()))??
    .ok_or_else(|| StoreError::Task("source_changed".into()))?;
    let translation = scope.translation;
    if let Some(held) = translation.cached(&file).await {
        if row.attested(&held) {
            return Ok(Some((file, held)));
        }
    }
    let held = runtime::hold_local_source(
        scope.store,
        scope.boot,
        &file,
        &row.revision,
        &CancellationToken::new(),
    )
    .await?;
    if !row.attested(&held) {
        return Ok(None);
    }
    let held = Arc::new(held);
    translation.remember(Arc::clone(&held)).await;
    Ok(Some((file, held)))
}

/// The attested object of one queued hash is gone. A provisional asset
/// retires. An unconfirmed binding settles as gone: the store discards only
/// the cores this boot published from that object and drops the binding;
/// the asset and its proved cores stay.
async fn retire(scope: Scope<'_>, target: &Target) {
    forget(scope.translation, &target.asset_id);
    let result = if target.reproof {
        confirm(scope, target, None).await.map(|_| ())
    } else {
        manager::discard_provisional(scope.store, scope.boot, &target.asset_id).await
    };
    if let Err(error) = result {
        tracing::warn!(%error, "retiring a changed translation source");
    }
}

/// Settle this boot's unconfirmed bindings of `target`'s asset with the
/// re-proof's digest, or (`None`) as gone. Returns whether the store holds
/// none of them on the live asset any more.
async fn confirm(
    scope: Scope<'_>,
    target: &Target,
    sha256: Option<String>,
) -> Result<bool, StoreError> {
    scope
        .store
        .confirm_translation_source(ConfirmTranslationSource {
            asset_id: target.asset_id.clone(),
            operation_id: target.operation_id.clone(),
            node_id: scope.boot.node_id.to_owned(),
            boot_id: scope.boot.boot_id.to_owned(),
            local_identity: target.local_identity.clone(),
            revision_key: target.revision_key.clone(),
            sha256,
            now_ms: crate::clock::clock_ms(),
        })
        .await
}

/// Recheck that the path still names the attested object, then promote. A
/// source that changed under the attestation retires the asset instead.
async fn settle(scope: Scope<'_>, promotion: &Promotion, sha256: String) -> Result<(), StoreError> {
    let translation = scope.translation;
    match promotion
        .source
        .recheck(scope.store, &promotion.file, &CancellationToken::new())
        .await
    {
        Ok(()) => {
            let mismatch = promotion
                .expected
                .as_deref()
                .is_some_and(|expected| expected != sha256);
            let promoted = match &promotion.expected {
                // The store compares the digests: a match confirms this
                // boot's binding, another digest retires the asset.
                Some(_) => confirm(scope, &promotion.target(), Some(sha256)).await,
                None => {
                    scope
                        .store
                        .promote_translation_source(PromoteTranslationSource {
                            asset_id: promotion.asset_id.clone(),
                            operation_id: promotion.operation_id.clone(),
                            node_id: scope.boot.node_id.to_owned(),
                            boot_id: scope.boot.boot_id.to_owned(),
                            local_identity: promotion.local_identity(),
                            revision_key: promotion.revision_key.clone(),
                            sha256,
                            now_ms: crate::clock::clock_ms(),
                        })
                        .await
                }
            };
            match promoted {
                Ok(true) => {
                    forget(translation, &promotion.asset_id);
                    if mismatch {
                        // This held object is not the asset's source: its
                        // key no longer vouches for this boot's ranges.
                        translation.unadopt(&promotion.revision_key);
                    }
                    Ok(())
                }
                // A refusal lost a guard the promotable set had a moment ago
                // (epoch, binding, catalogue revision). Keep the entry and its
                // digest under a failure backoff: the next pass drops it if
                // the store no longer lists it, and nothing is hashed again.
                Ok(false) => {
                    tracing::debug!("provisional translation source promotion refused");
                    translation.promotions().hold_back(&promotion.source, true);
                    Ok(())
                }
                Err(error) => {
                    translation.promotions().hold_back(&promotion.source, true);
                    Err(error)
                }
            }
        }
        Err(StoreError::Task(reason)) if reason == "source_changed" => {
            discard(scope, &promotion.source).await;
            Ok(())
        }
        // The recheck could not observe the source; retry it later.
        Err(_) => {
            translation.promotions().hold_back(&promotion.source, true);
            Ok(())
        }
    }
}

/// Retire every queued asset attested on `source`, or settle its unconfirmed
/// binding as gone: the object it held is no longer the catalogued source,
/// so no promotion or confirmation may name it.
async fn discard(scope: Scope<'_>, source: &Arc<VerifiedSource>) {
    let targets: Vec<Target> = scope
        .translation
        .promotions()
        .queue
        .iter()
        .filter(|queued| Arc::ptr_eq(&queued.promotion.source, source))
        .map(|queued| queued.promotion.target())
        .collect();
    for target in targets {
        retire(scope, &target).await;
    }
}

enum Outcome {
    Hashed(String),
    Paused,
    Changed,
    Failed,
}

/// Start the one background hash when no foreground reader waits for the
/// hash lane, the chosen source is not under foreground pressure, and the
/// lane and read-attestation admission are free now.
async fn start_next(worker: &LocalWorker<'_>) {
    let translation = &worker.models.translation;
    let yield_to = translation.reads.reader_waiting();
    if yield_to.waiting() {
        return;
    }
    // Each pressured source is left to its viewer and selection runs again;
    // the queue bounds the loop.
    let (promotion, demanded, demand_yield) = loop {
        let chosen = {
            let promotions = translation.promotions();
            if promotions.running.is_some() {
                return;
            }
            match choose(&promotions.candidates(), Instant::now()) {
                Some(index) => {
                    let entry = &promotions.queue[index];
                    (
                        entry.promotion.clone(),
                        entry.demanded,
                        Arc::clone(&promotions.demand_yield),
                    )
                }
                None => return,
            }
        };
        // Playback holds this source: starting would only take the lease
        // and park a few bytes.
        let (file_id, now) = (chosen.0.file.id, crate::clock::clock_ms());
        let pressured = worker
            .store
            .foreground_source_pressure(file_id, now)
            .await
            .unwrap_or(true);
        if !pressured {
            break chosen;
        }
        translation.promotions().leave_to_viewer(&chosen.0.source);
    };
    let limits = worker.reads.read_attestation_limits().await;
    let Some(lane) = translation.reads.try_hash_lane() else {
        return;
    };
    let Some(permit) = worker.reads.admit_read_attestation(limits) else {
        return;
    };
    let cancel = worker.shutdown.child_token();
    {
        let mut promotions = translation.promotions();
        if promotions.running.is_some() {
            return;
        }
        promotions.demand_yield.clear();
        promotions.running = Some(Running {
            source: Arc::clone(&promotion.source),
            cancel: cancel.clone(),
            demanded,
        });
    }
    let owned = Owned {
        store: Arc::clone(worker.store),
        models: Arc::clone(worker.models),
        node_id: worker.node_id.to_owned(),
    };
    let transcode = Arc::clone(&worker.reads);
    let shutdown = worker.shutdown.clone();
    tokio::spawn(async move {
        let hash_scope = HashScope {
            store: Arc::clone(&owned.store),
            transcode,
            node_id: owned.node_id.clone(),
            resource: read_attestation::promotion_resource(&owned.node_id),
            file_id: promotion.file.id,
            source_size: promotion.source.revision().source_size,
            source_mtime: promotion.source.revision().source_mtime,
            limits,
            cancel,
            shutdown,
            yield_to: Some(yield_to),
            yield_demand: (!demanded).then_some(demand_yield),
        };
        let scope = owned.scope();
        // The node's one running promotion ends only once its outcome is
        // recorded, and on every exit, a panic included: a pass never sees a
        // finished hash as unhashed, and promotion never stalls for the boot.
        let _running = Finish(scope.translation);
        match hash(scope, &promotion, hash_scope, lane, permit).await {
            Outcome::Hashed(sha256) => promotion.source.set_content_sha256(sha256),
            Outcome::Changed => discard(scope, &promotion.source).await,
            Outcome::Paused => scope
                .translation
                .promotions()
                .hold_back(&promotion.source, false),
            Outcome::Failed => scope
                .translation
                .promotions()
                .hold_back(&promotion.source, true),
        }
    });
}

/// Clears the running promotion and wakes the worker when the spawned hash
/// task ends, however it ends.
struct Finish<'a>(&'a super::Runtime);

impl Drop for Finish<'_> {
    fn drop(&mut self) {
        self.0.promotions().running = None;
        self.0.wake.notify_one();
    }
}

/// Hash the held object of `promotion.source` to its end on an independent
/// file description, resuming a prefix parked for the same object.
async fn hash(
    scope: Scope<'_>,
    promotion: &Promotion,
    hash_scope: HashScope,
    lane: tokio::sync::OwnedSemaphorePermit,
    permit: crate::admission::TranscodePermit,
) -> Outcome {
    let source = &promotion.source;
    let translation = scope.translation;
    let resumed = translation.promotions().take_parked(source);
    let work = match resumed {
        Some(parked) => {
            let (fence, hash) = parked.into_parts();
            Work { fence, hash }
        }
        None => match open(promotion).await {
            Some(work) => work,
            None => return changed_or_failed(scope, promotion).await,
        },
    };
    match read_attestation::custodied_hash(hash_scope, work, lane, permit).await {
        Hashed::Digest(sha256, _) => Outcome::Hashed(sha256),
        Hashed::Paused(work) => {
            translation.promotions().park(PausedVerification::new(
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
/// path without expecting its version, so another object of the same size
/// and mtime at the path is a change. A deleted path, or a new size or mtime
/// the catalogue has not seen yet, stays unavailable under backoff until a
/// rescan moves the catalogue revision.
async fn changed_or_failed(scope: Scope<'_>, promotion: &Promotion) -> Outcome {
    match promotion
        .source
        .recheck(scope.store, &promotion.file, &CancellationToken::new())
        .await
    {
        Err(StoreError::Task(reason)) if reason == "source_changed" => Outcome::Changed,
        _ => Outcome::Failed,
    }
}

#[cfg(test)]
pub(super) fn queued(translation: &super::Runtime) -> Vec<String> {
    translation
        .promotions()
        .queue
        .iter()
        .map(|queued| queued.promotion.asset_id.clone())
        .collect()
}

/// Drop the in-memory queue, as a lost entry would be.
#[cfg(test)]
pub(super) fn clear(translation: &super::Runtime) {
    let mut promotions = translation.promotions();
    promotions.queue.clear();
    promotions.backoff.clear();
}

/// Whether an entry waits in a way that keeps undemanded ones waiting too.
#[cfg(test)]
pub(super) fn holds_others(translation: &super::Runtime) -> bool {
    let now = Instant::now();
    let candidates = translation.promotions().candidates();
    candidates.iter().any(|candidate| candidate.pausing(now))
}

/// Whether every queued entry waits.
#[cfg(test)]
pub(super) fn all_wait(translation: &super::Runtime) -> bool {
    let now = Instant::now();
    let candidates = translation.promotions().candidates();
    !candidates.is_empty() && candidates.iter().all(|candidate| !candidate.ready(now))
}

#[cfg(test)]
pub(super) fn running(translation: &super::Runtime) -> bool {
    translation.promotions().running.is_some()
}

/// Put every queued asset under a failure backoff, or lift every backoff.
#[cfg(test)]
pub(super) fn back_off(translation: &super::Runtime, on: bool) {
    let mut promotions = translation.promotions();
    if on {
        let now = Instant::now();
        let assets: Vec<String> = promotions
            .queue
            .iter()
            .map(|entry| entry.promotion.asset_id.clone())
            .collect();
        for asset in assets {
            promotions.backoff.insert(asset, backoff(now, 0, true));
        }
    } else {
        promotions.backoff.clear();
    }
}

/// Park a promotion prefix and report the parked prefixes' sizes by file.
#[cfg(test)]
pub(super) fn park(translation: &super::Runtime, paused: PausedVerification) -> Vec<(i64, u64)> {
    let mut promotions = translation.promotions();
    promotions.park(paused);
    promotions
        .parked
        .iter()
        .map(|parked| (parked.revision().file_id, parked.hashed_bytes()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(now: Instant, seconds: u64) -> Instant {
        now + Duration::from_secs(seconds)
    }
    fn paused(now: Instant) -> Option<Backoff> {
        Some(Backoff {
            retry_at: at(now, 2),
            failures: 0,
            paused: true,
        })
    }
    fn failed(now: Instant) -> Option<Backoff> {
        Some(Backoff {
            retry_at: at(now, 5),
            failures: 1,
            paused: false,
        })
    }

    #[test]
    fn demanded_first_then_the_longest_parked_prefix_then_queue_order() {
        let now = Instant::now();
        let plain = Candidate::default();
        let parked = |bytes| Candidate {
            parked: bytes,
            ..plain
        };
        let demanded = Candidate {
            demanded: true,
            ..plain
        };
        assert_eq!(choose(&[plain, plain], now), Some(0));
        // A paused source keeps its place by its parked prefix: nine sources
        // behind it never start from zero ahead of it.
        let mut many = vec![plain; 9];
        many.push(parked(1 << 30));
        many.push(parked(1 << 10));
        assert_eq!(choose(&many, now), Some(9));
        many.push(demanded);
        assert_eq!(choose(&many, now), Some(11), "demand outranks a prefix");
        assert_eq!(choose(&[], now), None);
        // Hashed, running and backed-off entries are not started.
        let done = Candidate {
            hashed: true,
            ..plain
        };
        let running = Candidate {
            running: true,
            ..plain
        };
        let failing = Candidate {
            backoff: failed(now),
            ..plain
        };
        assert_eq!(choose(&[done, running, failing, plain], now), Some(3));
        assert_eq!(choose(&[failing], at(now, 6)), Some(0));
    }

    #[test]
    fn nothing_undemanded_starts_while_a_demanded_hash_pauses_or_runs() {
        let now = Instant::now();
        let plain = Candidate::default();
        let demanded_paused = Candidate {
            demanded: true,
            backoff: paused(now),
            ..plain
        };
        assert_eq!(choose(&[demanded_paused, plain], now), None);
        // Once its pause lapses it is chosen, ahead of the undemanded one.
        assert_eq!(choose(&[plain, demanded_paused], at(now, 3)), Some(1));
        // Nor does a demanded entry whose disk a viewer's captions want.
        let demanded_displaced = Candidate {
            demanded: true,
            backoff: paused(now).map(|b| Backoff { paused: false, ..b }),
            ..plain
        };
        assert_eq!(choose(&[demanded_displaced, plain], now), Some(1));
        assert!(!demand_waits(false, &[demanded_displaced], now));
        // A failing demanded entry does not hold the others off.
        let demanded_failing = Candidate {
            demanded: true,
            backoff: failed(now),
            ..plain
        };
        assert_eq!(choose(&[demanded_failing, plain], now), Some(1));
        // A running undemanded hash yields once a demanded entry is ready,
        // but not to its own source or to a demanded hash in a pause.
        let demanded = Candidate {
            demanded: true,
            ..plain
        };
        assert!(demand_waits(false, &[plain, demanded], now));
        assert!(!demand_waits(true, &[plain, demanded], now));
        assert!(!demand_waits(false, &[demanded_paused], now));
        let demanded_running = Candidate {
            running: true,
            ..demanded
        };
        assert!(!demand_waits(false, &[demanded_running], now));
    }
}
