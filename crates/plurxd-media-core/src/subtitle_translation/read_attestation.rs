//! Process-local read proof, deliberately separate from inference readiness.
//!
//! A persisted inode/boot receipt cannot prove bytes after a process/OS restart.
//! Authorized readers may trigger this full held-file hash. Its bounded,
//! exact read-preparation lease participates in the existing source arbiter;
//! it creates no media session, fake analysis job, or foreground exemption.
//! The existing task owns custody through every blocking join. Playback source
//! pressure pauses it; the next authorized read resumes the held prefix.
use super::runtime::SourceHash;
use crate::{
    api_error::ApiError,
    fragment_index_cluster::{open_source_playback_fence, SourceFence},
};
use axum::http::StatusCode;
use plurx_core::{domain::MediaFile, fs_secure::FileIdentity};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::atomic::{AtomicU8, Ordering},
    sync::{Arc, LazyLock, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

const MAX_ENTRIES: usize = 64;
const NO_BORROWED_SLOT: u8 = MAX_ENTRIES as u8;
/// The read-preparation lease slot reserved for provisional-source promotion.
/// Read attestations and borrowed slots never use it, so a long promotion
/// hash takes no slot from playback preparation.
const PROMOTION_SLOT: u8 = plurx_core::store::background_jobs_resources::SUBTITLE_PROMOTION_SLOT;
const _: () = assert!(PROMOTION_SLOT as usize == MAX_ENTRIES - 1);
/// The coordinator lease resource of the node's one promotion hash.
pub(super) fn promotion_resource(node_id: &str) -> String {
    format!("subtitle-read-attest:{node_id}:{PROMOTION_SLOT}")
}

/// A request that a background hash yield the node's hash lane: a
/// foreground read attestation found the lane held, or a demanded promotion
/// waits behind an undemanded one. The hash parks its prefix and yields, the
/// way it yields to playback pressure. A request lapses on its own after a
/// few seconds (on the monotonic clock), so a waiter that never retries
/// cannot hold the hash off.
pub(super) struct YieldSignal {
    /// Nanoseconds after [`EPOCH`] until which the request stands.
    until_ns: std::sync::atomic::AtomicU64,
    notify: tokio::sync::Notify,
}
static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);
const YIELD_FOR: Duration = Duration::from_secs(3);
fn monotonic_ns() -> u64 {
    u64::try_from(EPOCH.elapsed().as_nanos()).unwrap_or(u64::MAX)
}
impl YieldSignal {
    pub(super) fn new() -> Self {
        Self {
            until_ns: std::sync::atomic::AtomicU64::new(0),
            notify: tokio::sync::Notify::new(),
        }
    }
    pub(super) fn signal(&self) {
        let until = monotonic_ns().saturating_add(YIELD_FOR.as_nanos() as u64);
        self.until_ns.store(until, Ordering::Release);
        self.notify.notify_waiters();
    }
    pub(super) fn clear(&self) {
        self.until_ns.store(0, Ordering::Release);
    }
    pub(super) fn waiting(&self) -> bool {
        monotonic_ns() < self.until_ns.load(Ordering::Acquire)
    }
    /// Resolves once a yield is requested.
    async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.waiting() {
                return;
            }
            notified.await;
        }
    }
}
async fn yield_requested(signal: Option<&YieldSignal>) {
    match signal {
        Some(signal) => signal.wait().await,
        None => std::future::pending().await,
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Key {
    file_id: i64,
    size: i64,
    mtime: i64,
    path: PathBuf,
    sha256: String,
    identity: FileIdentity,
    object_version: String,
}
pub(super) struct Work {
    pub(super) fence: SourceFence,
    pub(super) hash: SourceHash,
}
enum Status {
    Running,
    Paused(Work),
    Ready(Arc<SourceFence>),
    Failed { changed: bool, retry_at: Instant },
}
struct Entry {
    slot: u8,
    key: Key,
    status: Status,
}
pub(crate) struct ReadAttestations {
    entries: Mutex<VecDeque<Entry>>,
    borrowed_slot: AtomicU8,
    cancel: CancellationToken,
    waiting: Arc<YieldSignal>,
    /// The node's one full-source hash I/O lane. Read attestation and
    /// provisional-source promotion share it; it belongs to the node's
    /// runtime, so separate nodes (and test fixtures) never contend.
    hash_io: Arc<Semaphore>,
}
pub struct ReadPreparationSlot {
    owner: Arc<ReadAttestations>,
    slot: u8,
}

impl ReadPreparationSlot {
    pub(crate) fn resource(&self, node_id: &str) -> String {
        format!("subtitle-read-attest:{node_id}:{}", self.slot)
    }
}

impl Drop for ReadPreparationSlot {
    fn drop(&mut self) {
        let _entries = self.owner.entries();
        self.owner
            .borrowed_slot
            .store(NO_BORROWED_SLOT, Ordering::Relaxed);
    }
}
impl Drop for ReadAttestations {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
fn pending() -> ApiError {
    ApiError::TypedRetry {
        status: StatusCode::TOO_EARLY,
        code: "source_verifying",
        message: "Source bytes are being verified; retry this read".into(),
        retry_after_seconds: 1,
    }
}
fn changed() -> ApiError {
    ApiError::typed(StatusCode::GONE, "source_changed", "The source changed")
}
impl ReadAttestations {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            entries: Mutex::new(VecDeque::new()),
            borrowed_slot: AtomicU8::new(NO_BORROWED_SLOT),
            cancel: CancellationToken::new(),
            waiting: Arc::new(YieldSignal::new()),
            hash_io: Arc::new(Semaphore::new(1)),
        })
    }
    /// The node's hash lane, taken without waiting.
    pub(super) fn try_hash_lane(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        Arc::clone(&self.hash_io).try_acquire_owned().ok()
    }
    /// Hold the node's hash lane, as a long hash would.
    #[cfg(test)]
    pub(super) fn hash_lane(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.try_hash_lane()
            .expect("a fresh node's hash lane is free")
    }
    /// Allocation shares the subtitle cache lock and its existing lease keys.
    pub(super) fn try_borrow_slot(self: &Arc<Self>) -> Option<ReadPreparationSlot> {
        let entries = self.entries.try_lock().ok()?;
        if self.borrowed_slot.load(Ordering::Relaxed) != NO_BORROWED_SLOT {
            return None;
        }
        let slot = (0..MAX_ENTRIES as u8).rev().find(|slot| {
            *slot != PROMOTION_SLOT && !entries.iter().any(|entry| entry.slot == *slot)
        })?;
        self.borrowed_slot.store(slot, Ordering::Relaxed);
        Some(ReadPreparationSlot {
            owner: Arc::clone(self),
            slot,
        })
    }
    /// How many read attestations this process has started or cached.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn entry_count(&self) -> usize {
        self.entries().len()
    }
    /// The signal a promotion hash yields the hash lane to.
    pub(super) fn reader_waiting(&self) -> Arc<YieldSignal> {
        Arc::clone(&self.waiting)
    }
    fn entries(&self) -> std::sync::MutexGuard<'_, VecDeque<Entry>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    /// A cached answer for `key`, or `None` when the caller must start (or
    /// resume) verification.
    ///
    /// Every cache hit has already reopened the current pathname and compared
    /// its complete held identity and object version. Rechecking the held
    /// source is media I/O, and `entries` is a std mutex that async callers
    /// take on workers, so the check never runs under it: the ready fence is
    /// snapshotted, checked on the media bound with the lock released, and
    /// acted on only if the entry still holds that same fence.
    async fn lookup(&self, key: &Key) -> Option<Result<(), ApiError>> {
        let ready = {
            let entries = self.entries();
            let index = entries.iter().position(|entry| entry.key == *key)?;
            match &entries[index].status {
                Status::Ready(fence) => Arc::clone(fence),
                Status::Running => return Some(Err(pending())),
                Status::Failed { changed: true, .. } => return Some(Err(changed())),
                Status::Failed { retry_at, .. } if *retry_at > Instant::now() => {
                    return Some(Err(pending()))
                }
                Status::Failed { .. } | Status::Paused(_) => return None,
            }
        };
        let valid = ready.unchanged().await
            && plurx_core::media_io::identity(&ready.handle).await.ok() == Some(key.identity);
        let mut entries = self.entries();
        // Moved or replaced while the check waited: `start` decides from the
        // entry as it is now.
        let index = entries.iter().position(|entry| {
            entry.key == *key
                && matches!(&entry.status, Status::Ready(fence) if Arc::ptr_eq(fence, &ready))
        })?;
        if !valid {
            entries.remove(index);
            return None;
        }
        if let Some(entry) = entries.remove(index) {
            entries.push_back(entry);
        }
        Some(Ok(()))
    }
    fn start(&self, key: &Key, fresh: Work) -> Result<Work, ApiError> {
        let mut entries = self.entries();
        if let Some(index) = entries.iter().position(|entry| entry.key == *key) {
            match &entries[index].status {
                Status::Running | Status::Ready(_) => return Err(pending()),
                Status::Failed { changed: true, .. } => return Err(changed()),
                Status::Failed { retry_at, .. } if *retry_at > Instant::now() => {
                    return Err(pending())
                }
                _ => {}
            }
            return Ok(
                match std::mem::replace(&mut entries[index].status, Status::Running) {
                    Status::Paused(work) => work,
                    _ => fresh,
                },
            );
        }
        let borrowed = self.borrowed_slot.load(Ordering::Relaxed);
        let capacity = MAX_ENTRIES - 1 - usize::from(borrowed != NO_BORROWED_SLOT);
        if entries.len() >= capacity {
            let idle = entries
                .iter()
                .position(|entry| !matches!(entry.status, Status::Running))
                .ok_or_else(pending)?;
            entries.remove(idle);
        }
        let slot = (0..MAX_ENTRIES as u8)
            .find(|slot| {
                *slot != borrowed
                    && *slot != PROMOTION_SLOT
                    && !entries.iter().any(|entry| entry.slot == *slot)
            })
            .ok_or_else(pending)?;
        entries.push_back(Entry {
            slot,
            key: key.clone(),
            status: Status::Running,
        });
        Ok(fresh)
    }
    /// This method grants no read authority. Both local and grant-bound callers
    /// must apply their own authorization before and after using this proof.
    pub(crate) async fn authorize(
        self: &Arc<Self>,
        services: &super::ReadServices<'_>,
        file: &MediaFile,
        sha256: &str,
    ) -> Result<(), ApiError> {
        if services.shutdown.is_cancelled() || self.cancel.is_cancelled() {
            return Err(pending());
        }
        let opened = tokio::time::timeout(
            Duration::from_secs(2),
            open_source_playback_fence(file, None),
        )
        .await
        .map_err(|_| pending())?
        .map_err(|_| changed())?;
        let identity = plurx_core::media_io::identity(&opened.handle)
            .await
            .map_err(|_| changed())?;
        if u64::try_from(file.size).ok() != Some(identity.size) || !opened.unchanged().await {
            return Err(changed());
        }
        let key = Key {
            file_id: file.id,
            size: file.size,
            mtime: file.mtime,
            path: file.path.clone(),
            sha256: sha256.into(),
            identity,
            object_version: opened.object_version().into(),
        };
        if let Some(result) = self.lookup(&key).await {
            return result;
        }
        let limits = services.transcode.read_attestation_limits().await;
        let Some(lane) = self.try_hash_lane() else {
            // A background promotion yields the lane to this reader.
            self.waiting.signal();
            return Err(pending());
        };
        self.waiting.clear();
        let permit = services
            .transcode
            .admit_read_attestation(limits)
            .ok_or_else(pending)?;
        // The lane and admission are taken without waiting, so a refused
        // request does no media work. The hash's identity check is an fstat
        // of the source: it waits on the media bound, and the descriptor is
        // duplicated only once the slot is held.
        let slot = plurx_core::media_io::slot().await;
        let hash_handle = opened.handle.try_clone().map_err(|_| changed())?;
        let hash = slot
            .run(move || SourceHash::new(hash_handle, identity))
            .await
            .map_err(|_| changed())?
            .map_err(|_| changed())?;
        let fresh = Work {
            hash,
            fence: opened,
        };
        let work = self.start(&key, fresh)?;
        let slot = self
            .entries()
            .iter()
            .find(|entry| entry.key == key)
            .map(|entry| entry.slot)
            .ok_or_else(pending)?;
        let owner = Arc::downgrade(self);
        let scope = HashScope {
            store: Arc::clone(services.store),
            transcode: Arc::clone(&services.transcode),
            node_id: services.node_id.to_owned(),
            resource: format!("subtitle-read-attest:{}:{slot}", services.node_id),
            file_id: key.file_id,
            source_size: key.size,
            source_mtime: key.mtime,
            limits,
            cancel: self.cancel.child_token(),
            shutdown: services.shutdown.clone(),
            yield_to: None,
            yield_demand: None,
        };
        // The owned task survives request cancellation. It holds no AppState or
        // strong cache owner; dropping Runtime cancels it without an Arc cycle.
        tokio::spawn(async move {
            let store = Arc::clone(&scope.store);
            let status = match custodied_hash(scope, work, lane, permit).await {
                Hashed::Digest(digest, work) => {
                    let valid = digest == key.sha256
                        && work.fence.unchanged().await
                        && final_source(&*store, &key).await;
                    if valid {
                        Status::Ready(Arc::new(work.fence))
                    } else {
                        failed(true)
                    }
                }
                Hashed::Paused(work) => Status::Paused(work),
                Hashed::Failed { changed } => failed(changed),
            };
            finish(&owner, &key, status);
        });
        Err(pending())
    }
}

/// Where a custodied full-source hash runs: its exact source owner, the
/// read-preparation lease resource it holds, and its admission limits.
pub(super) struct HashScope {
    pub(super) store: Arc<dyn plurx_core::store::Store>,
    pub(super) transcode: Arc<dyn crate::fragment_admission::ReadCapacity>,
    pub(super) node_id: String,
    pub(super) resource: String,
    pub(super) file_id: i64,
    pub(super) source_size: i64,
    pub(super) source_mtime: i64,
    pub(super) limits: (usize, usize),
    pub(super) cancel: CancellationToken,
    pub(super) shutdown: CancellationToken,
    /// A background hash yields to waiting foreground readers.
    pub(super) yield_to: Option<Arc<YieldSignal>>,
    /// An undemanded promotion hash also yields to a demanded one.
    pub(super) yield_demand: Option<Arc<YieldSignal>>,
}
/// How a custodied hash ended. Every read has joined and the source custody
/// and lease are settled before this is returned.
pub(super) enum Hashed {
    /// The held object hashed to its end; the caller rechecks its path.
    Digest(String, Work),
    /// Playback pressure, lease loss or refused admission paused the hash;
    /// the settled prefix resumes on a later attempt.
    Paused(Work),
    Failed {
        changed: bool,
    },
}

/// One full held-source hash inside the existing source arbiter: an exact
/// coordinator lease on a read-preparation slot, registered source custody,
/// the shared hash I/O lane and read-attestation admission per chunk.
/// Playback pressure pauses it with its prefix intact.
pub(super) async fn custodied_hash(
    scope: HashScope,
    work: Work,
    lane: tokio::sync::OwnedSemaphorePermit,
    permit: crate::admission::TranscodePermit,
) -> Hashed {
    let HashScope {
        store,
        transcode,
        node_id,
        resource,
        file_id,
        source_size,
        source_mtime,
        limits,
        cancel,
        shutdown,
        yield_to,
        yield_demand,
    } = scope;
    use plurx_core::cluster::coordination::{LeaseClaim, StoreCoordinator};
    use plurx_core::store::background_jobs_resources::{
        BackgroundSourceOwner, BackgroundSourceRegistration,
    };
    let mut work = work;
    let mut lane = lane;
    let mut permit = permit;
    let coordinator = match StoreCoordinator::new(Arc::clone(&store), node_id.clone()) {
        Ok(value) => value,
        Err(_) => {
            return Hashed::Paused(work);
        }
    };
    // Slots are process-cache slots, not source keys. Reuse keeps lease
    // metadata bounded; the coordinator's monotone fence owns each run.
    let mut lease = match coordinator
        .acquire(&resource, Duration::from_secs(30))
        .await
    {
        Ok(LeaseClaim::Acquired(lease)) => lease,
        _ => {
            return Hashed::Paused(work);
        }
    };
    let source_owner = BackgroundSourceOwner::ReadAttestation {
        lease: lease.clone(),
        file_id,
        source_size,
        source_mtime,
    };
    let custody = match store
        .register_background_source_custody(source_owner.clone(), crate::clock::clock_ms())
        .await
    {
        Ok(BackgroundSourceRegistration::Registered(receipt)) => receipt,
        _ => {
            crate::background_jobs::settle_read_lease(&store, &source_owner, None, false).await;
            return Hashed::Paused(work);
        }
    };
    if cancel.is_cancelled()
        || shutdown.is_cancelled()
        || crate::clock::clock_ms() >= lease.expires_at_unix_ms
    {
        // Activation succeeded, but no hash worker or source read was
        // started. The exact armed custody is physically settled here.
        settle_activated_without_reader(&store, &source_owner, custody).await;
        return Hashed::Paused(work);
    }
    let budget = crate::background_jobs::SourceReadBudget::from_existing_custody(
        Arc::clone(&store),
        &custody,
        cancel.clone(),
    );
    let pressure = budget.wait_pressure();
    tokio::pin!(pressure);
    let mut renewal = tokio::time::interval(Duration::from_secs(5));
    renewal.tick().await;
    let status = loop {
        let chunk_cancel = cancel.child_token();
        let read_cancel = chunk_cancel.clone();
        let read_budget = Arc::clone(&budget);
        let mut chunk = tokio::task::spawn_blocking(move || {
            let _cpu = permit;
            let result = work.hash.step_budgeted(&read_cancel, &read_budget);
            (work, result, lane)
        });
        let mut pause = false;
        let joined = loop {
            tokio::select! {
                biased;
                ()=shutdown.cancelled()=>{chunk_cancel.cancel();break chunk.await;},
                ()=cancel.cancelled()=>{chunk_cancel.cancel();break chunk.await;},
                ()=&mut pressure=>{pause=true;chunk_cancel.cancel();break chunk.await;},
                ()=yield_requested(yield_to.as_deref())=>{pause=true;chunk_cancel.cancel();break chunk.await;},
                ()=yield_requested(yield_demand.as_deref())=>{pause=true;chunk_cancel.cancel();break chunk.await;},
                _=renewal.tick()=>{
                    match coordinator.renew(&lease,Duration::from_secs(30)).await {
                        Ok(Some(next))=>lease=next,
                        _=>{pause=true;chunk_cancel.cancel();break chunk.await;}
                    }
                },
                result=&mut chunk=>break result,
            }
        };
        let (next, result, io) = match joined {
            Ok(value) => value,
            Err(_) => break Hashed::Failed { changed: false },
        };
        work = next;
        lane = io;
        // Cancellation and shutdown stop the hash like pressure: the settled
        // prefix stays intact for its owner to park or drop.
        let pause = pause || cancel.is_cancelled() || shutdown.is_cancelled();
        match result {
            Err(error) if pause && error.to_string().contains("worker_interrupted") => {
                break Hashed::Paused(work)
            }
            Err(error) => {
                break Hashed::Failed {
                    changed: error.to_string().contains("source_changed"),
                }
            }
            // A step that reached the end holds the complete digest even
            // when a pause arrived with it.
            Ok(Some(digest)) => break Hashed::Digest(digest, work),
            Ok(None) if pause => break Hashed::Paused(work),
            Ok(None) => {}
        }
        tokio::task::yield_now().await;
        let Some(next) = transcode.admit_read_attestation(limits) else {
            break Hashed::Paused(work);
        };
        permit = next;
    };
    // Every hash/read future has physically joined before either its
    // exact coordinator fence or its source custody can be returned.
    crate::background_jobs::settle_read_lease(&store, &source_owner, Some(custody), true).await;
    status
}
async fn settle_activated_without_reader(
    store: &Arc<dyn plurx_core::store::Store>,
    owner: &plurx_core::store::background_jobs_resources::BackgroundSourceOwner,
    receipt: plurx_core::store::background_jobs_resources::BackgroundSourceCustodyToken,
) {
    // This scope activated successfully and started no reader. Its physical
    // join proof must be recorded before the armed receipt can be deleted.
    crate::background_jobs::settle_read_lease(store, owner, Some(receipt), true).await;
}

fn failed(changed: bool) -> Status {
    Status::Failed {
        changed,
        retry_at: Instant::now() + Duration::from_secs(5),
    }
}
fn finish(owner: &Weak<ReadAttestations>, key: &Key, status: Status) {
    if let Some(owner) = owner.upgrade() {
        let mut entries = owner.entries();
        if let Some(entry) = entries.iter_mut().find(|entry| entry.key == *key) {
            entry.status = status;
        }
    }
}
async fn final_source(store: &dyn plurx_core::store::Store, key: &Key) -> bool {
    let Ok(Ok(Some(file))) =
        tokio::time::timeout(Duration::from_secs(2), store.get_file(key.file_id)).await
    else {
        return false;
    };
    if file.size != key.size || file.mtime != key.mtime || file.path != key.path {
        return false;
    }
    let Ok(Ok(fence)) = tokio::time::timeout(
        Duration::from_secs(2),
        open_source_playback_fence(&file, Some(&key.object_version)),
    )
    .await
    else {
        return false;
    };
    fence.unchanged().await
        && plurx_core::media_io::identity(&fence.handle).await.ok() == Some(key.identity)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::io::Write;

    #[tokio::test]
    async fn borrowed_source_read_slot_uses_the_existing_pool_and_is_released() {
        let directory = crate::test_tempdir().expect("source directory");
        let path = directory.path().join("source.mkv");
        std::fs::write(&path, b"source").expect("source");
        let (key, fresh) = work(&file(path), &"a".repeat(64)).await;
        let cache = ReadAttestations::new();
        let slot = cache.try_borrow_slot().expect("one free slot");
        assert_eq!(
            slot.resource("media-node"),
            "subtitle-read-attest:media-node:62"
        );
        assert!(cache.try_borrow_slot().is_none());
        {
            let mut entries = cache.entries();
            for index in 0..(MAX_ENTRIES as u8 - 2) {
                let mut occupied = key.clone();
                occupied.file_id += i64::from(index) + 1;
                entries.push_back(Entry {
                    slot: index,
                    key: occupied,
                    status: Status::Running,
                });
            }
        }
        drop(slot);
        assert!(cache.start(&key, fresh).is_ok());
        assert_eq!(cache.entries().back().expect("new subtitle entry").slot, 62);
        assert_eq!(
            promotion_resource("media-node"),
            "subtitle-read-attest:media-node:63",
            "promotion holds its own slot"
        );
        assert!(cache.try_borrow_slot().is_none());
    }

    fn file(path: PathBuf) -> MediaFile {
        let metadata = std::fs::metadata(&path).expect("source metadata");
        let mtime = metadata
            .modified()
            .expect("mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("epoch")
            .as_secs() as i64;
        MediaFile {
            audio_equivalence: Vec::new(),
            id: 41,
            item_id: 7,
            path,
            size: metadata.len() as i64,
            mtime,
            duration_ms: Some(1000),
            container: Some("mkv".into()),
            video_codec: None,
            video_codec_tag: None,
            field_order: None,
            video_profile: None,
            width: None,
            height: None,
            bit_depth: None,
            hdr: None,
            hdr_format: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            hdr10plus_authored: None,
            dolby_vision: Default::default(),
            bitrate: None,
            audio_streams: vec![],
            subtitle_streams: vec![],
            downloaded_subtitles: vec![],
            scanned_at: 1,
            audio_offset_ms: 0,
            probed: true,
        }
    }
    async fn work(file: &MediaFile, expected: &str) -> (Key, Work) {
        let fence = open_source_playback_fence(file, None)
            .await
            .expect("held source");
        let identity = plurx_core::media_io::identity(&fence.handle)
            .await
            .expect("identity");
        let key = Key {
            file_id: file.id,
            size: file.size,
            mtime: file.mtime,
            path: file.path.clone(),
            sha256: expected.into(),
            identity,
            object_version: fence.object_version().into(),
        };
        let hash = SourceHash::new(fence.handle.try_clone().expect("hash handle"), identity)
            .expect("hash state");
        (key, Work { fence, hash })
    }
    #[tokio::test]
    async fn restarted_reader_requires_full_hash_and_held_cache_rejects_replacement() {
        let directory = crate::test_tempdir().expect("directory");
        let path = directory.path().join("source.mkv");
        let bytes = vec![37_u8; 128 * 1024 + 17];
        std::fs::write(&path, &bytes).expect("source");
        let expected = hex::encode(Sha256::digest(&bytes));
        // No process boot ID, old producer receipt, admin, demand or model is
        // available: only the immutable asset's expected full byte digest.
        let cache = ReadAttestations::new();
        let media = file(path.clone());
        let (key, fresh) = work(&media, &expected).await;
        assert!(cache.lookup(&key).await.is_none());
        let mut hashing = cache.start(&key, fresh).expect("single flight");
        assert!(hashing
            .hash
            .step(&cache.cancel)
            .expect("first chunk")
            .is_none());
        finish(&Arc::downgrade(&cache), &key, Status::Paused(hashing));
        let (_, fresh) = work(&media, &expected).await;
        let mut resumed = cache.start(&key, fresh).expect("resume held prefix");
        assert!(resumed
            .hash
            .step(&cache.cancel)
            .expect("last data")
            .is_none());
        let digest = resumed
            .hash
            .step(&cache.cancel)
            .expect("EOF")
            .expect("digest");
        assert_eq!(
            digest, expected,
            "resume must not restart or skip the prefix"
        );
        finish(
            &Arc::downgrade(&cache),
            &key,
            Status::Ready(Arc::new(resumed.fence)),
        );
        assert!(cache.lookup(&key).await.expect("retained proof").is_ok());
        let replacement = directory.path().join("replacement");
        std::fs::write(&replacement, &bytes).expect("same-sized replacement");
        std::fs::rename(replacement, &path).expect("replace named object");
        let (replacement_key, _) = work(&file(path), &expected).await;
        assert!(
            cache.lookup(&replacement_key).await.is_none(),
            "same bytes/scan revision do not reuse another physical identity"
        );
        let restarted = ReadAttestations::new();
        assert!(
            restarted.lookup(&replacement_key).await.is_none(),
            "an in-memory proof cannot survive restart as an inode receipt"
        );
    }
    /// A cache hit rechecks the held source, which is media I/O. With every
    /// media slot held, as a hung mount leaves them, the recheck must wait on
    /// the media bound, and it must not wait while holding `entries`: async
    /// readers take that std mutex on runtime workers.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_cache_hit_recheck_queues_on_the_media_bound_without_the_entries_lock() {
        let directory = crate::test_tempdir().expect("directory");
        let path = directory.path().join("source.mkv");
        std::fs::write(&path, b"verified source").expect("source");
        let cache = ReadAttestations::new();
        let media = file(path);
        let (key, fresh) = work(&media, &"a".repeat(64)).await;
        let started = cache.start(&key, fresh).expect("start");
        finish(
            &Arc::downgrade(&cache),
            &key,
            Status::Ready(Arc::new(started.fence)),
        );

        let held = plurx_core::media_io::hold_every_slot().await;
        let lookup = tokio::spawn({
            let cache = Arc::clone(&cache);
            let key = key.clone();
            async move { cache.lookup(&key).await.map(|result| result.is_ok()) }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !lookup.is_finished(),
            "the cache-hit recheck ran without a media slot"
        );
        assert!(
            cache.entries.try_lock().is_ok(),
            "the recheck waits for a media slot while holding the entries lock"
        );

        drop(held);
        let hit = tokio::time::timeout(Duration::from_secs(5), lookup)
            .await
            .expect("the recheck runs once a slot is free")
            .expect("lookup task");
        assert_eq!(hit, Some(true), "an untouched verified source is a hit");
    }
    #[tokio::test]
    async fn concurrent_reads_single_flight_and_cache_budget_preserve_live_work() {
        let directory = crate::test_tempdir().expect("directory");
        let mut source = tempfile::NamedTempFile::new_in(directory.path()).expect("source");
        source.write_all(b"one physical source").expect("bytes");
        let media = file(source.path().into());
        let cache = ReadAttestations::new();
        let (key, fresh) = work(&media, &"a".repeat(64)).await;
        let _owned = cache.start(&key, fresh).expect("first reader");
        let (_, duplicate) = work(&media, &key.sha256).await;
        assert_eq!(
            cache
                .start(&key, duplicate)
                .err()
                .expect("no duplicate")
                .code(),
            Some("source_verifying")
        );
        for index in 1..MAX_ENTRIES {
            let mut other = key.clone();
            other.file_id += index as i64;
            cache.entries().push_back(Entry {
                slot: index as u8,
                key: other,
                status: Status::Running,
            });
        }
        let mut extra = key.clone();
        extra.file_id = 9000;
        let (_, fresh) = work(&media, &key.sha256).await;
        assert!(cache.start(&extra, fresh).is_err());
        assert_eq!(cache.entries().len(), MAX_ENTRIES);
        assert!(matches!(cache.entries()[0].status, Status::Running));
        cache.entries()[1].status = failed(false);
        let (_, fresh) = work(&media, &key.sha256).await;
        assert!(
            cache.start(&extra, fresh).is_ok(),
            "only inactive entries can evict"
        );
        assert_eq!(cache.entries().len(), MAX_ENTRIES);
        finish(&Arc::downgrade(&cache), &key, failed(true));
        assert_eq!(
            cache
                .lookup(&key)
                .await
                .expect("failure")
                .expect_err("closed")
                .code(),
            Some("source_changed")
        );
    }
    #[tokio::test]
    async fn activated_cancelled_read_scope_settles_exact_armed_receipt() {
        use plurx_core::cluster::coordination::{LeaseClaim, StoreCoordinator};
        use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary};
        use plurx_core::store::background_jobs_resources::{
            BackgroundSourceOwner, BackgroundSourceRegistration,
        };
        use plurx_core::store::{SqliteStore, Store};

        let directory = crate::test_tempdir().expect("database directory");
        let database = directory.path().join("read-attestation.db");
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open(&database).expect("real store"));
        let library = store
            .create_library(&NewLibrary {
                name: "read attestation cancellation".into(),
                kind: LibraryKind::Movies,
                paths: vec!["/attest".into()],
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "source".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let file_id = store
            .upsert_file(item, "/attest/source.mkv", 100, 1, &Default::default())
            .await
            .expect("file");
        let coordinator = StoreCoordinator::new(Arc::clone(&store), "worker").expect("owner");
        let lease = match coordinator
            .acquire("subtitle-read-attest:worker:0", Duration::from_secs(30))
            .await
            .expect("lease")
        {
            LeaseClaim::Acquired(lease) => lease,
            other => panic!("expected acquired lease, got {other:?}"),
        };
        let owner = BackgroundSourceOwner::ReadAttestation {
            lease,
            file_id,
            source_size: 100,
            source_mtime: 1,
        };
        let receipt = match store
            .register_background_source_custody(owner.clone(), crate::clock::clock_ms())
            .await
            .expect("custody registration")
        {
            BackgroundSourceRegistration::Registered(receipt) => receipt,
            other => panic!("expected custody receipt, got {other:?}"),
        };
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(cancelled.is_cancelled(), "cancel before any read starts");
        settle_activated_without_reader(&store, &owner, receipt.clone()).await;
        let connection = rusqlite::Connection::open(&database).expect("inspect store");
        let remaining: i64 = connection
            .query_row(
                "SELECT count(*) FROM source_leases WHERE lease_id=?1",
                [&receipt.custody_id],
                |row| row.get(0),
            )
            .expect("exact custody count");
        assert_eq!(
            remaining, 0,
            "activated cancelled scope must settle its exact receipt"
        );
    }

    #[test]
    fn dropping_runtime_cancels_owned_read_work_without_strong_owner_cycle() {
        let cache = ReadAttestations::new();
        let weak = Arc::downgrade(&cache);
        let task_cancel = cache.cancel.child_token();
        drop(cache);
        assert!(weak.upgrade().is_none());
        assert!(task_cancel.is_cancelled());
        assert_eq!(pending().code(), Some("source_verifying"));
    }
}
