//! Private staged-startup ownership; never a membership-removal shortcut.
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::time::Duration;

pub(crate) type Keepalive = Option<std::sync::Arc<dyn Send + Sync>>;

/// OpenRaft 0.9 joins its core without joining the state-machine worker or
/// its detached snapshot builders. Each actual SQL producer owns a sender;
/// receivers observe retirement only after the last producer has dropped.
#[cfg(feature = "sqlite")]
#[derive(Debug, Clone)]
pub(crate) struct SqliteStorageOwner {
    lifetime: tokio::sync::watch::Sender<()>,
    retirement: tokio::sync::watch::Sender<bool>,
    held_entries: tokio::sync::watch::Sender<bool>,
    held: tokio::sync::watch::Sender<Option<crate::HeldEntry>>,
    last_hold: crate::held_entry::LastHold,
}

#[cfg(feature = "sqlite")]
impl Default for SqliteStorageOwner {
    fn default() -> Self {
        Self {
            lifetime: tokio::sync::watch::channel(()).0,
            retirement: tokio::sync::watch::channel(false).0,
            held_entries: tokio::sync::watch::channel(false).0,
            held: tokio::sync::watch::channel(None).0,
            last_hold: Default::default(),
        }
    }
}

#[cfg(feature = "sqlite")]
impl SqliteStorageOwner {
    pub(crate) fn drain(&self) -> SqliteStorageDrain {
        SqliteStorageDrain {
            lifetime: self.lifetime.subscribe(),
            retirement: self.retirement.clone(),
            held_entries: self.held_entries.clone(),
            held: self.held.subscribe(),
        }
    }

    /// Plurx patch 44: publish the entry this node's storage refuses.
    pub(crate) fn hold(&self, entry: crate::HeldEntry) -> crate::held_entry::Holding {
        crate::held_entry::Holding::new(&self.held, &self.last_hold, entry)
    }

    pub(crate) async fn retirement_requested(&self) {
        requested(&self.retirement).await;
    }

    /// Plurx patch 43: the node is stopping, so an apply waiting for its
    /// storage to recover gives up the wait.
    pub(crate) async fn held_entries_released(&self) {
        requested(&self.held_entries).await;
    }
}

#[cfg(feature = "sqlite")]
async fn requested(signal: &tokio::sync::watch::Sender<bool>) {
    let mut signal = signal.subscribe();
    while !*signal.borrow_and_update() {
        if signal.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(feature = "sqlite")]
#[derive(Debug, Clone)]
pub(crate) struct SqliteStorageDrain {
    lifetime: tokio::sync::watch::Receiver<()>,
    retirement: tokio::sync::watch::Sender<bool>,
    held_entries: tokio::sync::watch::Sender<bool>,
    held: tokio::sync::watch::Receiver<Option<crate::HeldEntry>>,
}

#[cfg(feature = "sqlite")]
impl SqliteStorageDrain {
    /// Plurx patch 44: the entry this node's storage refuses now, if any.
    pub(crate) fn held(&self) -> tokio::sync::watch::Receiver<Option<crate::HeldEntry>> {
        self.held.clone()
    }

    /// Stop only work still waiting for snapshot storage admission. Accepted
    /// applies, installs, builds and publication retain their full lifetimes.
    pub(crate) fn request_retirement(&self) {
        self.release_held_entries();
        self.retirement.send_replace(true);
    }

    /// Plurx patch 43: end the wait of an entry this node's storage refuses.
    /// Every teardown calls this before it waits for the snapshot executor,
    /// whose accepted install can be queued behind that entry.
    pub(crate) fn release_held_entries(&self) {
        self.held_entries.send_replace(true);
    }

    pub(crate) async fn wait(&self) {
        let mut retired = self.lifetime.clone();
        while retired.changed().await.is_ok() {}
    }
}

/// An unconfirmed owner must never release the caller's directory lease.
#[derive(Default)]
pub(crate) struct CompletionClaim(Keepalive);

impl CompletionClaim {
    pub(crate) fn new(keepalive: &Keepalive) -> Self {
        Self(keepalive.clone())
    }
    pub(crate) fn confirmed(&mut self) {
        self.0.take();
    }
}

impl Drop for CompletionClaim {
    fn drop(&mut self) {
        if let Some(keepalive) = self.0.take() {
            tracing::error!("startup retirement is unconfirmed; retaining caller lease");
            std::mem::forget(keepalive);
        }
    }
}

struct StorageCleanup {
    work: Pin<Box<dyn Future<Output = Result<(), ()>> + Send>>,
    claim: CompletionClaim,
}

/// Actual staged listeners and their spawned connections survive Client handoff.
#[derive(Default)]
pub(crate) struct StartupListenerOwner {
    // A detached split-brain check holds AppState, including the SQLite read
    // pool and mapped logs. Even an idle one prevents activation on Windows.
    monitors: Vec<tokio::task::JoinHandle<()>>,
    listeners: Vec<(
        tokio::task::JoinHandle<()>,
        axum_server::Handle<std::net::SocketAddr>,
    )>,
}

impl StartupListenerOwner {
    #[cfg(any(feature = "sqlite", feature = "cache"))]
    pub(crate) fn track_monitors(&mut self, tasks: [tokio::task::JoinHandle<()>; 2]) {
        self.monitors.extend(tasks);
    }

    pub(crate) fn track(
        &mut self,
        task: tokio::task::JoinHandle<()>,
        handle: axum_server::Handle<std::net::SocketAddr>,
    ) {
        self.listeners.push((task, handle));
    }

    pub(crate) fn stop_admitting(&self) {
        // Stop the watchdog before its worker. Neither runs durable work.
        for task in &self.monitors {
            task.abort();
        }
        for (_, handle) in &self.listeners {
            handle.graceful_shutdown(None);
        }
    }

    pub(crate) async fn finish(&mut self) -> Result<(), crate::Error> {
        for (_, handle) in &self.listeners {
            // Durable work has drained before residual idle transports close.
            handle.shutdown();
        }
        for (task, handle) in &mut self.listeners {
            task.await
                .map_err(|error| crate::Error::Error(error.to_string().into()))?;
            // Server shutdown may return before its connection tasks. The
            // actual watcher count, including bounded TLS handshakes, is the fence.
            while handle.connection_count() != 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        self.listeners.clear();
        for monitor in &mut self.monitors {
            if let Err(error) = monitor.await
                && !error.is_cancelled()
            {
                return Err(crate::Error::Error(error.to_string().into()));
            }
        }
        self.monitors.clear();
        Ok(())
    }
}

pub(crate) struct StartupStorageOwner {
    enabled: bool,
    cleanup: Vec<StorageCleanup>,
    keepalive: Keepalive,
}

impl StartupStorageOwner {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            cleanup: Vec::new(),
            keepalive: None,
        }
    }

    pub(crate) fn retain(&mut self, keepalive: Keepalive) {
        self.keepalive = keepalive;
    }

    pub(crate) fn handoff(&mut self) {
        for cleanup in &mut self.cleanup {
            cleanup.claim.confirmed();
        }
        self.cleanup.clear();
    }

    fn protect(&mut self, work: impl Future<Output = Result<(), ()>> + Send + 'static) {
        self.cleanup.push(StorageCleanup {
            work: Box::pin(work),
            claim: CompletionClaim::new(&self.keepalive),
        });
    }

    pub(crate) fn protect_wal(&mut self, wal: hiqlite_wal::ShutdownHandle) {
        if self.enabled {
            self.protect(async move {
                if let Err(error) = wal.shutdown().await {
                    tracing::error!(?error, "staged partial WAL cleanup failed");
                    return Err(());
                }
                Ok(())
            });
        }
    }

    #[cfg(feature = "sqlite")]
    pub(crate) fn protect_writer(
        &mut self,
        writer: flume::Sender<crate::store::state_machine::sqlite::writer::WriterRequest>,
    ) {
        self.protect_sqlite_writer(writer, None);
    }

    #[cfg(feature = "sqlite")]
    pub(crate) fn protect_sqlite_writer(
        &mut self,
        writer: flume::Sender<crate::store::state_machine::sqlite::writer::WriterRequest>,
        producers: Option<SqliteStorageDrain>,
    ) {
        if self.enabled {
            self.protect(async move {
                if let Some(producers) = producers {
                    producers.request_retirement();
                    producers.wait().await;
                }
                let (tx, rx) = tokio::sync::oneshot::channel();
                if writer
                    .send_async(
                        crate::store::state_machine::sqlite::writer::WriterRequest::Shutdown(tx),
                    )
                    .await
                    .is_err()
                    || rx.await.is_err()
                {
                    tracing::error!("staged partial SQLite writer cleanup failed");
                    return Err(());
                }
                Ok(())
            });
        }
    }

    #[cfg(feature = "sqlite")]
    pub(crate) fn protect_db(&mut self, state: &crate::app_state::StateRaftDB) {
        if !self.enabled {
            return;
        }
        let stopped = state.is_raft_stopped.clone();
        let snapshots = state.snapshot_executor.clone();
        let raft = state.raft.clone();
        let wal = state.shutdown_handle.clone();
        let writer = state.sql_writer.clone();
        let producers = state.storage_drain.clone();
        self.protect(async move {
            stopped.store(true, Ordering::Relaxed);
            snapshots.request_shutdown();
            producers.release_held_entries();
            // Never cancel an accepted durable snapshot to satisfy a caller
            // deadline. Retain this owner until it releases storage ownership.
            while !snapshots.wait_for_shutdown(Duration::from_secs(5)).await {
                tracing::warn!("staged SQLite cleanup retains accepted snapshot ownership");
            }
            if let Err(error) = raft.shutdown().await {
                tracing::error!(
                    ?error,
                    "staged SQLite Raft cleanup failed; no clean termination claim"
                );
                return Err(());
            }
            // RaftCore termination is not state-machine termination. Keep
            // storage live through every accepted apply and snapshot build.
            producers.request_retirement();
            producers.wait().await;
            if let Err(error) = wal.shutdown().await {
                tracing::error!(
                    ?error,
                    "staged SQLite WAL cleanup failed; no clean termination claim"
                );
                return Err(());
            }
            let (tx, rx) = tokio::sync::oneshot::channel();
            if writer
                .send_async(
                    crate::store::state_machine::sqlite::writer::WriterRequest::Shutdown(tx),
                )
                .await
                .is_err()
                || rx.await.is_err()
            {
                tracing::error!("staged SQLite writer cleanup failed; no clean termination claim");
                return Err(());
            }
            Ok(())
        });
    }

    #[cfg(feature = "cache")]
    pub(crate) fn protect_cache(&mut self, state: &crate::app_state::StateRaftCache) {
        if !self.enabled {
            return;
        }
        let stopped = state.is_raft_stopped.clone();
        let snapshots = state.snapshot_executor.clone();
        let raft = state.raft.clone();
        let wal = state.shutdown_handle.clone();
        self.protect(async move {
            stopped.store(true, Ordering::Relaxed);
            snapshots.request_shutdown();
            while !snapshots.wait_for_shutdown(Duration::from_secs(5)).await {
                tracing::warn!("staged cache cleanup retains accepted snapshot ownership");
            }
            if let Err(error) = raft.shutdown().await {
                tracing::error!(
                    ?error,
                    "staged cache Raft cleanup failed; no clean termination claim"
                );
                return Err(());
            }
            if let Some(wal) = wal
                && let Err(error) = wal.shutdown().await
            {
                tracing::error!(
                    ?error,
                    "staged cache WAL cleanup failed; no clean termination claim"
                );
                return Err(());
            }
            // No leave/remove proposal: durable fenced reduction is separate.
            Ok(())
        });
    }
}

/// The blocking WAL constructor cannot be interrupted safely. Its owned task
/// must deliver the result to either startup or cancellation cleanup, never
/// to a dropped JoinHandle while the interval syncer retains the writer.
struct PendingWal<C: openraft::RaftTypeConfig> {
    claim: CompletionClaim,
    task: Option<
        tokio::task::JoinHandle<Result<hiqlite_wal::LogStore<C>, hiqlite_wal::error::Error>>,
    >,
}

impl<C: openraft::RaftTypeConfig> Drop for PendingWal<C> {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            let mut claim = std::mem::take(&mut self.claim);
            tokio::spawn(async move {
                match task.await {
                    Ok(Ok(store)) => {
                        let stopped = store.shutdown_handle().shutdown().await;
                        drop(store);
                        match stopped {
                            Ok(()) => claim.confirmed(),
                            Err(error) => {
                                tracing::error!(?error, "cancelled WAL constructor cleanup failed")
                            }
                        }
                    }
                    Ok(Err(error)) => tracing::error!(?error, "cancelled WAL constructor failed"),
                    Err(error) => tracing::error!(?error, "cancelled WAL constructor task failed"),
                }
            });
        }
    }
}

pub(crate) async fn start_wal<C: openraft::RaftTypeConfig>(
    path: String,
    sync: hiqlite_wal::LogSync,
    size: u32,
    staged: bool,
    keepalive: Keepalive,
) -> Result<hiqlite_wal::LogStore<C>, crate::Error> {
    if !staged {
        return Ok(hiqlite_wal::LogStore::<C>::start(path, sync, size).await?);
    }
    let claim = CompletionClaim::new(&keepalive);
    let mut pending = PendingWal {
        claim,
        task: Some(tokio::spawn(hiqlite_wal::LogStore::<C>::start_staged(
            path, sync, size,
        ))),
    };
    let result = pending.task.as_mut().expect("owned constructor task").await;
    pending.task.take();
    let store = result??;
    pending.claim.confirmed();
    Ok(store)
}

#[cfg(feature = "sqlite")]
type SqliteState = crate::store::state_machine::sqlite::state_machine::StateMachineSqlite;

#[cfg(feature = "sqlite")]
type DbRaft = openraft::Raft<crate::store::state_machine::sqlite::TypeConfigSqlite>;

/// Raft::new can perform an inline snapshot build before spawning its core.
/// Keep that constructor alive across caller cancellation, including its
/// blocking filesystem work, rather than dropping its storage future.
#[cfg(feature = "sqlite")]
struct PendingDbRaft {
    task: Option<tokio::task::JoinHandle<Result<DbRaft, openraft::error::Fatal<crate::NodeId>>>>,
    cleanup: Option<DbRaftCleanup>,
}

#[cfg(feature = "sqlite")]
struct DbRaftCleanup {
    producers: SqliteStorageDrain,
    wal: hiqlite_wal::ShutdownHandle,
    writer: flume::Sender<crate::store::state_machine::sqlite::writer::WriterRequest>,
    claim: CompletionClaim,
}

#[cfg(feature = "sqlite")]
impl DbRaftCleanup {
    async fn drain(mut self, raft: Option<DbRaft>) {
        if let Some(raft) = raft
            && let Err(error) = raft.shutdown().await
        {
            tracing::error!(?error, "cancelled Raft constructor core cleanup failed");
            return;
        }
        self.producers.request_retirement();
        self.producers.wait().await;
        let wal = self.wal.shutdown().await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self
            .writer
            .send_async(crate::store::state_machine::sqlite::writer::WriterRequest::Shutdown(tx))
            .await
            .is_err()
            || rx.await.is_err()
        {
            tracing::error!("cancelled Raft constructor writer cleanup is unconfirmed");
            return;
        }
        if let Err(error) = wal {
            tracing::error!(
                ?error,
                "cancelled Raft constructor WAL cleanup is unconfirmed"
            );
            return;
        }
        self.claim.confirmed();
    }
}

#[cfg(feature = "sqlite")]
impl Drop for PendingDbRaft {
    fn drop(&mut self) {
        if let (Some(task), Some(cleanup)) = (self.task.take(), self.cleanup.take()) {
            // An inline constructor build can itself be waiting below its
            // storage floor. Stop that unaccepted work before joining it.
            cleanup.producers.request_retirement();
            tokio::spawn(async move {
                match task.await {
                    Ok(Ok(raft)) => cleanup.drain(Some(raft)).await,
                    Ok(Err(error)) => {
                        tracing::warn!(
                            ?error,
                            "cancelled Raft constructor returned a storage error"
                        );
                        cleanup.drain(None).await;
                    }
                    Err(error) => {
                        tracing::error!(
                            ?error,
                            "Raft constructor task is uncertain; retaining lease"
                        );
                        // Panic may have detached blocking I/O. Drop retains
                        // the real lease instead of claiming terminal drain.
                        drop(cleanup);
                    }
                }
            });
        }
    }
}

#[cfg(feature = "sqlite")]
pub(crate) async fn construct_db_raft<F>(
    constructor: F,
    producers: SqliteStorageDrain,
    wal: hiqlite_wal::ShutdownHandle,
    writer: flume::Sender<crate::store::state_machine::sqlite::writer::WriterRequest>,
    keepalive: Keepalive,
) -> Result<DbRaft, crate::Error>
where
    F: Future<Output = Result<DbRaft, openraft::error::Fatal<crate::NodeId>>> + Send + 'static,
{
    let cleanup = DbRaftCleanup {
        producers,
        wal,
        writer,
        claim: CompletionClaim::new(&keepalive),
    };
    let mut pending = PendingDbRaft {
        task: Some(tokio::spawn(constructor)),
        cleanup: Some(cleanup),
    };
    let result = pending.task.as_mut().expect("owned Raft constructor").await;
    pending.task.take();
    let mut cleanup = pending
        .cleanup
        .take()
        .expect("owned Raft constructor cleanup");
    match result {
        Ok(Ok(raft)) => {
            // No await between handoff and the caller's full-state guard.
            cleanup.claim.confirmed();
            Ok(raft)
        }
        Ok(Err(error)) => {
            // A handled constructor error can still be cancelled while
            // drainage waits. Its cleanup remains owned independently.
            tokio::spawn(cleanup.drain(None)).await?;
            Err(error.into())
        }
        Err(error) => Err(error.into()),
    }
}

#[cfg(feature = "sqlite")]
struct PendingSqlite {
    claim: CompletionClaim,
    task: Option<tokio::task::JoinHandle<Result<SqliteState, crate::Error>>>,
}

#[cfg(feature = "sqlite")]
impl Drop for PendingSqlite {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            let mut claim = std::mem::take(&mut self.claim);
            tokio::spawn(async move {
                match task.await {
                    Ok(Ok(state)) => {
                        // Constructor-owned snapshot recovery is complete
                        // before its writer can be drained; never abort it.
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        if state.write_tx.send_async(crate::store::state_machine::sqlite::writer::WriterRequest::Shutdown(tx)).await.is_err()
                            || rx.await.is_err() {
                            tracing::error!("cancelled SQLite constructor writer cleanup failed");
                        } else {
                            drop(state);
                            claim.confirmed();
                        }
                    }
                    Ok(Err(error)) => {
                        tracing::error!(?error, "cancelled SQLite constructor failed")
                    }
                    Err(error) => {
                        tracing::error!(?error, "cancelled SQLite constructor task failed")
                    }
                }
            });
        }
    }
}

#[cfg(feature = "sqlite")]
pub(crate) async fn construct_sqlite<F>(
    constructor: F,
    keepalive: Keepalive,
) -> Result<SqliteState, crate::Error>
where
    F: Future<Output = Result<SqliteState, crate::Error>> + Send + 'static,
{
    let claim = CompletionClaim::new(&keepalive);
    let mut pending = PendingSqlite {
        claim,
        task: Some(tokio::spawn(constructor)),
    };
    let result = pending
        .task
        .as_mut()
        .expect("owned SQLite constructor task")
        .await;
    pending.task.take();
    let state = result??;
    pending.claim.confirmed();
    Ok(state)
}

impl Drop for StartupStorageOwner {
    fn drop(&mut self) {
        for cleanup in self.cleanup.drain(..) {
            // This owner survives cancellation of the requesting startup
            // future. Shutdown ordering never depends on that future polling.
            tokio::spawn(async move {
                let StorageCleanup { work, mut claim } = cleanup;
                if work.await.is_ok() {
                    claim.confirmed();
                }
            });
        }
    }
}

#[cfg(feature = "cache")]
type CacheState = crate::store::state_machine::memory::state_machine::StateMachineMemory;

#[cfg(feature = "cache")]
struct PendingCache {
    claim: CompletionClaim,
    task: Option<tokio::task::JoinHandle<Result<CacheState, crate::Error>>>,
}

#[cfg(feature = "cache")]
impl Drop for PendingCache {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            let claim = std::mem::take(&mut self.claim);
            tokio::spawn(async move {
                let _retained_claim = claim;
                match task.await {
                    // Finish accepted snapshot restoration before dropping
                    // sender ownership. TTL receivers then close and release
                    // their KV senders; no restoration task is aborted.
                    Ok(Ok(state)) => drop(state),
                    Ok(Err(error)) => tracing::error!(?error, "cancelled cache constructor failed"),
                    Err(error) => {
                        tracing::error!(?error, "cancelled cache constructor task failed")
                    }
                }
            });
        }
    }
}

#[cfg(feature = "cache")]
pub(crate) async fn construct_cache<F>(
    constructor: F,
    keepalive: Keepalive,
) -> Result<CacheState, crate::Error>
where
    F: Future<Output = Result<CacheState, crate::Error>> + Send + 'static,
{
    let claim = CompletionClaim::new(&keepalive);
    let mut pending = PendingCache {
        claim,
        task: Some(tokio::spawn(constructor)),
    };
    let result = pending
        .task
        .as_mut()
        .expect("owned cache constructor task")
        .await;
    pending.task.take();
    let state = result??;
    pending.claim.confirmed();
    Ok(state)
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {

    #[tokio::test]
    async fn staged_shutdown_releases_monitor_state_before_storage_publication() {
        let state = std::sync::Arc::new(());
        let weak = std::sync::Arc::downgrade(&state);
        let worker = tokio::spawn(async move {
            let _state = state;
            std::future::pending::<()>().await;
        });
        let watchdog = tokio::spawn(std::future::pending::<()>());
        let worker_observer = worker.abort_handle();
        let watchdog_observer = watchdog.abort_handle();
        let mut owner = super::StartupListenerOwner::default();
        owner.track_monitors([watchdog, worker]);
        assert!(weak.upgrade().is_some());
        owner.stop_admitting();
        owner.finish().await.expect("both monitors joined");
        assert!(worker_observer.is_finished() && watchdog_observer.is_finished());
        assert!(weak.upgrade().is_none());
    }

    async fn producer_test_state(root: &std::path::Path) -> super::SqliteState {
        super::SqliteState::new(
            &root.join("data").to_string_lossy(),
            "state.db",
            1,
            false,
            16,
            1,
            std::time::Duration::from_secs(600),
            #[cfg(feature = "s3")]
            None,
            false,
            #[cfg(feature = "backup")]
            30,
            false,
            crate::applied_mark::AppliedMark::new::<&str>(&[]),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn sqlite_retirement_wakes_below_floor_builder_without_closing_its_writer() {
        use openraft::RaftSnapshotBuilder;
        use openraft::storage::RaftStateMachine;
        let root = std::env::temp_dir().join(format!(
            "sqlite-deferred-retirement-{}",
            uuid::Uuid::now_v7()
        ));
        std::fs::create_dir(&root).unwrap();
        let lease_path = root.join("root.lock");
        let lease = std::fs::File::create(&lease_path).unwrap();
        lease.lock().unwrap();
        let probe = std::fs::File::open(&lease_path).unwrap();
        let mut state = producer_test_state(&root).await;
        let current = root.join("data/state_machine/snapshots/current");
        let before = std::fs::read(&current).unwrap();
        let writer = state.write_tx.clone();
        let mut builder = state.get_snapshot_builder().await;
        let deferred =
            crate::snapshot_admission::DeferredTestDatabase::new(builder.database_path.clone());
        let mut owner = super::StartupStorageOwner::new(true);
        owner.retain(Some(std::sync::Arc::new(lease)));
        owner.protect_sqlite_writer(writer.clone(), Some(state.storage_owner.drain()));
        let build = tokio::spawn(async move { builder.build_snapshot().await });
        deferred.observed().await;
        drop(state);
        let super::StorageCleanup {
            mut work,
            mut claim,
        } = owner.cleanup.pop().unwrap();
        drop(owner);
        assert!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(work.as_mut().poll(cx).is_pending()))
                .await
        );
        let result = build.await.unwrap();
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("retired before storage admission")
        );
        assert!(
            !writer.is_disconnected(),
            "retirement wakes admission while the writer is live"
        );
        assert!(probe.try_lock().is_err(), "no writer ACK yet");
        assert_eq!(
            std::fs::read(&current).unwrap(),
            before,
            "deferred work never publishes"
        );
        assert!(work.await.is_ok());
        claim.confirmed();
        assert!(writer.is_disconnected());
        probe
            .try_lock()
            .expect("actual lease released after physical writer shutdown");
        drop(probe);
        drop(deferred);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn cancelled_raft_constructor_finishes_accepted_build_before_releasing_storage() {
        use openraft::RaftSnapshotBuilder;
        use openraft::storage::RaftStateMachine;
        use std::future::Future as _;
        let root = std::env::temp_dir().join(format!(
            "sqlite-constructor-retirement-{}",
            uuid::Uuid::now_v7()
        ));
        std::fs::create_dir(&root).unwrap();
        let lease_path = root.join("root.lock");
        let lease = std::fs::File::create(&lease_path).unwrap();
        lease.lock().unwrap();
        let probe = std::fs::File::open(&lease_path).unwrap();
        let mut state = producer_test_state(&root).await;
        let writer = state.write_tx.clone();
        let producers = state.storage_owner.drain();
        let mut builder = state.get_snapshot_builder().await;
        assert!(
            fs4::available_space(&builder.database_path).unwrap()
                >= crate::snapshot_admission::snapshot_storage_requirement(&builder.database_path)
                    .unwrap()
        );
        // Admission succeeds, then the actual builder waits for publication
        // ownership. Cancellation must retain this accepted build's future.
        let publication = builder.snapshot_files.clone().lock_owned().await;
        let wal = hiqlite_wal::LogStore::<crate::store::state_machine::sqlite::TypeConfigSqlite>::start_staged(
            root.join("wal").to_string_lossy().into_owned(), hiqlite_wal::LogSync::Immediate, 1024 * 1024,
        ).await.unwrap();
        let shutdown = wal.shutdown_handle();
        let (entered, accepted) = tokio::sync::oneshot::channel();
        let (persisted, built) = tokio::sync::oneshot::channel();
        let writer_probe = writer.clone();
        let request = tokio::spawn(super::construct_db_raft(
            async move {
                let mut build = Box::pin(builder.build_snapshot());
                assert!(
                    std::future::poll_fn(|cx| std::task::Poll::Ready(
                        build.as_mut().poll(cx).is_pending()
                    ))
                    .await
                );
                entered.send(()).unwrap();
                drop(build.await.unwrap());
                persisted.send(()).unwrap();
                drop(state);
                Err(openraft::error::Fatal::Stopped)
            },
            producers,
            shutdown,
            writer,
            Some(std::sync::Arc::new(lease)),
        ));
        accepted.await.unwrap();
        request.abort();
        assert!(matches!(request.await, Err(error) if error.is_cancelled()));
        assert!(probe.try_lock().is_err());
        assert!(!writer_probe.is_disconnected());
        drop(publication);
        // This test uses the real, unpaused Tokio clock. A failed drain
        // must fail observation, never strand an unabortable kernel waiter.
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            built
                .await
                .expect("accepted builder persisted despite constructor requester cancellation");
            loop {
                match probe.try_lock() {
                    Ok(()) => break,
                    Err(std::fs::TryLockError::WouldBlock) => {}
                    Err(error) => panic!("actual root lease probe failed: {error}"),
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("physical drainage must be observed within 15s; timeout is not a drain receipt");
        assert!(writer_probe.is_disconnected());
        assert!(
            uuid::Uuid::parse_str(
                std::fs::read_to_string(root.join("data/state_machine/snapshots/current"))
                    .unwrap()
                    .trim()
            )
            .is_ok()
        );
        assert_eq!(
            wal.status_handle().snapshot().state,
            hiqlite_wal::WalRuntimeState::Stopped
        );
        drop(wal);
        drop(probe);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn sqlite_retirement_waits_for_detached_snapshot_builder_before_writer_and_root_release()
    {
        use crate::store::state_machine::sqlite::{
            state_machine::StateMachineSqlite, writer::WriterRequest,
        };
        use openraft::RaftSnapshotBuilder;
        use openraft::storage::RaftStateMachine;
        use std::future::Future as _;

        let root =
            std::env::temp_dir().join(format!("sqlite-producer-drain-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&root).unwrap();
        let lock = root.join("root.lock");
        let lease = std::fs::File::create(&lock).unwrap();
        lease.lock().unwrap();
        let probe = std::fs::File::open(&lock).unwrap();
        let data = root.join("data").to_string_lossy().into_owned();
        let mut state = StateMachineSqlite::new(
            &data,
            "state.db",
            1,
            false,
            16,
            1,
            std::time::Duration::from_secs(600),
            #[cfg(feature = "s3")]
            None,
            false,
            #[cfg(feature = "backup")]
            30,
            false,
            crate::applied_mark::AppliedMark::new::<&str>(&[]),
        )
        .await
        .unwrap();
        let writer = state.write_tx.clone();
        let mut owner = super::StartupStorageOwner::new(true);
        owner.retain(Some(std::sync::Arc::new(lease)));
        owner.protect_sqlite_writer(writer.clone(), Some(state.storage_owner.drain()));
        let builder = state.get_snapshot_builder().await;
        let mut detached = builder.clone();
        assert!(
            fs4::available_space(&builder.database_path).unwrap()
                >= crate::snapshot_admission::snapshot_storage_requirement(&builder.database_path)
                    .unwrap()
        );
        let publication = builder.snapshot_files.clone().lock_owned().await;
        let (entered, started) = tokio::sync::oneshot::channel();
        let build = tokio::spawn(async move {
            let mut build = Box::pin(detached.build_snapshot());
            assert!(
                std::future::poll_fn(|cx| std::task::Poll::Ready(
                    build.as_mut().poll(cx).is_pending()
                ))
                .await
            );
            entered.send(()).unwrap();
            // This is the actual writer-backed builder, after its parent
            // state machine retired, as in OpenRaft's detached build task.
            build.await.unwrap()
        });
        started.await.unwrap();
        drop(state);
        let super::StorageCleanup {
            mut work,
            mut claim,
        } = owner.cleanup.pop().unwrap();
        drop(owner);
        assert!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(work.as_mut().poll(cx).is_pending()))
                .await,
            "a live snapshot builder still owns storage after the worker retires"
        );
        drop(builder);
        assert!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(work.as_mut().poll(cx).is_pending()))
                .await,
            "the detached builder clone retains its own producer lifetime"
        );
        assert!(probe.try_lock().is_err(), "actual root lease remains held");
        let (metadata, read) = tokio::sync::oneshot::channel();
        writer
            .send_async(WriterRequest::MetadataRead(metadata))
            .await
            .unwrap();
        read.await
            .expect("the real SQL writer remains live for accepted work");
        drop(publication);
        drop(build.await.unwrap());
        assert!(
            probe.try_lock().is_err(),
            "producer retirement is not a writer ACK"
        );
        assert!(work.await.is_ok(), "the real writer confirms its shutdown");
        claim.confirmed();
        assert!(writer.is_disconnected());
        assert!(!root.join("data/state_machine/lock").exists());
        probe
            .try_lock()
            .expect("only confirmed drainage releases the root");
        drop(probe);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn k06_handed_off_tls_drain_retains_lease_until_real_writer_and_connections_stop() {
        use crate::store::state_machine::sqlite::writer::WriterRequest;
        use std::fs::OpenOptions;
        use std::net::TcpListener;
        use std::time::Duration;
        let root = std::env::temp_dir().join(format!("k06-client-drain-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&root).unwrap();
        let lease_path = root.join("daemon.lock");
        let lease = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lease_path)
            .unwrap();
        lease.lock().unwrap();
        let reserve = || {
            TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
        };
        let raft = reserve();
        let mut api = reserve();
        while api == raft {
            api = reserve();
        }
        let config = crate::NodeConfig {
            node_id: 1,
            nodes: vec![crate::Node {
                id: 1,
                addr_raft: raft.to_string(),
                addr_api: api.to_string(),
            }],
            data_dir: root.join("db").to_string_lossy().into_owned().into(),
            listen_addr_api: "127.0.0.1".into(),
            listen_addr_raft: "127.0.0.1".into(),
            secret_raft: "k06-drain-raft-secret".into(),
            secret_api: "k06-drain-api-secret".into(),
            tls_api: Some(crate::tls::ServerTlsConfig::TlsAutoCertificates),
            tls_raft: Some(crate::tls::ServerTlsConfig::TlsAutoCertificates),
            ..Default::default()
        };
        // This private factory fixture proves resource ownership, not clock
        // admission. No observer, fabricated sample or promotion is supplied.
        let client = crate::start::start_node_inner::<crate::empty::Empty>(
            Box::new(config),
            None,
            crate::start::StartupPhase::ClockObservation,
        )
        .await
        .unwrap();
        client.wait_until_healthy_db().await;
        assert!(client.has_retained_startup_resources());
        let state = client.inner.state.as_ref().unwrap();
        let pool = state.raft_db.read_pool.clone();
        let reader = pool.get().await.expect("hold a read lease across shutdown");
        let wal = state.raft_db.wal_status.clone();
        let membership = client
            .local_db_raft_metrics()
            .unwrap()
            .membership_snapshot();
        let http = reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .build()
            .unwrap();
        assert!(
            http.get(format!("https://{api}/ping"))
                .send()
                .await
                .unwrap()
                .status()
                .is_success()
        );
        // Real socket accepted by the TLS listener; its handshake is unfinished.
        let pending_tls = tokio::net::TcpStream::connect(api).await.unwrap();
        let (entered, accepted) = tokio::sync::oneshot::channel();
        let (release, release_rx) = tokio::sync::oneshot::channel();
        state
            .raft_db
            .sql_writer
            .send_async(WriterRequest::HoldForStartupDrain {
                entered,
                release: release_rx,
            })
            .await
            .unwrap();
        accepted.await.unwrap();
        let (done, drained) = tokio::sync::oneshot::channel();
        let cleanup_client = client.clone();
        let cleanup = tokio::spawn(async move {
            cleanup_client.shutdown_retained_startup().await.unwrap();
            drop(lease);
            let _ = done.send(());
        });
        let requester = tokio::spawn(cleanup);
        requester.abort();
        assert!(requester.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if tokio::net::TcpStream::connect(api).await.is_err()
                    && tokio::net::TcpStream::connect(raft).await.is_err()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let probe = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lease_path)
            .unwrap();
        assert!(
            probe.try_lock().is_err(),
            "directory lease released while accepted writer work is held"
        );
        assert_eq!(
            client
                .local_db_raft_metrics()
                .unwrap()
                .membership_snapshot()
                .members,
            membership.members,
            "cleanup must not remove membership"
        );
        release.send(()).unwrap();
        drop(pending_tls);
        tokio::time::timeout(Duration::from_secs(15), async {
            while pool.status().size > 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("idle readers drained while the final lease is still checked out");
        assert!(
            probe.try_lock().is_err(),
            "borrowed SQLite reader still owns storage"
        );
        drop(reader);
        tokio::time::timeout(Duration::from_secs(15), drained)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            wal.snapshot().state,
            hiqlite_wal::WalRuntimeState::Stopped,
            "WAL must be terminal before lease release"
        );
        assert!(
            state.raft_db.sql_writer.is_disconnected(),
            "SQL writer must be terminal before lease release"
        );
        assert!(
            pool.is_closed(),
            "a retained client cannot reuse the old image"
        );
        assert_eq!(pool.status().size, 0, "no staged SQLite handle may survive");
        assert!(!client.has_retained_startup_resources());
        probe.try_lock().unwrap();
        let _raft = TcpListener::bind(raft).unwrap();
        let _api = TcpListener::bind(api).unwrap();
        drop(probe);
        drop(http);
        drop(client);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn k06_cancelled_wal_constructor_retains_real_writer_until_drained() {
        use crate::store::state_machine::sqlite::TypeConfigSqlite;
        let root = std::env::temp_dir().join(format!(
            "k06-wal-cancel-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let lock_path = root.join("root.lock");
        let lease = std::fs::File::create(&lock_path).unwrap();
        lease.lock().unwrap();
        let probe = std::fs::File::open(&lock_path).unwrap();
        let keepalive: super::Keepalive = Some(std::sync::Arc::new(lease));
        let claim = super::CompletionClaim::new(&keepalive);
        drop(keepalive);
        let path = root.join("wal").to_string_lossy().into_owned();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let owned_path = path.clone();
        let requester = tokio::spawn(async move {
            let mut pending = super::PendingWal {
                claim,
                task: Some(tokio::spawn(async move {
                    let store = hiqlite_wal::LogStore::<TypeConfigSqlite>::start_staged(
                        owned_path,
                        hiqlite_wal::LogSync::IntervalMillis(60_000),
                        1024 * 1024,
                    )
                    .await?;
                    ready_tx.send(store.status_handle()).unwrap();
                    // Deterministic constructor-result handoff boundary. The
                    // production owner must survive cancellation here.
                    release_rx.await.unwrap();
                    Ok(store)
                })),
            };
            let result = pending.task.as_mut().unwrap().await;
            pending.task.take();
            result
        });
        let status = ready_rx.await.expect("real writer started");
        requester.abort();
        assert!(requester.await.unwrap_err().is_cancelled());
        assert_ne!(
            status.snapshot().state,
            hiqlite_wal::WalRuntimeState::Stopped
        );
        assert!(
            probe.try_lock().is_err(),
            "constructor cancellation must retain the actual root lease"
        );
        let released = tokio::task::spawn_blocking(move || {
            probe.lock().unwrap();
            probe
        });
        release_tx.send(()).unwrap();
        let probe = tokio::time::timeout(std::time::Duration::from_secs(5), released)
            .await
            .expect("owned cancellation cleanup drains real writer")
            .expect("root lease waiter joined");
        assert_eq!(
            status.snapshot().state,
            hiqlite_wal::WalRuntimeState::Stopped
        );
        let replacement = hiqlite_wal::LogStore::<TypeConfigSqlite>::start(
            path,
            hiqlite_wal::LogSync::Immediate,
            1024 * 1024,
        )
        .await
        .expect("OS lock released, not merely requester cancelled");
        replacement.shutdown_handle().shutdown().await.unwrap();
        drop(probe);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn startup_missing_writer_ack_retains_the_root_lease() {
        let root =
            std::env::temp_dir().join(format!("startup-missing-ack-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("root.lock");
        let lease = std::fs::File::create(&path).unwrap();
        lease.lock().unwrap();
        let probe = std::fs::File::open(&path).unwrap();
        let mut owner = super::StartupStorageOwner::new(true);
        owner.retain(Some(std::sync::Arc::new(lease)));
        let (writer, requests) = flume::unbounded();
        let producer = super::SqliteStorageOwner::default();
        owner.protect_sqlite_writer(writer, Some(producer.drain()));
        drop(producer);
        let super::StorageCleanup { work, claim } = owner.cleanup.pop().unwrap();
        drop(owner);
        let receiver = tokio::spawn(async move {
            match requests.recv_async().await.unwrap() {
                crate::store::state_machine::sqlite::writer::WriterRequest::Shutdown(ack) => {
                    drop(ack)
                }
                _ => panic!("expected shutdown request"),
            }
        });
        assert!(
            work.await.is_err(),
            "missing shutdown ACK is not a terminal receipt"
        );
        receiver.await.unwrap();
        drop(claim);
        assert!(
            probe.try_lock().is_err(),
            "unknown retirement must retain the actual root lease"
        );
        // Do not unlink a guarded path: custody intentionally lasts for this
        // isolated test process, whose exit closes the retained descriptor.
        drop(probe);
    }

    #[tokio::test]
    async fn sqlite_close_failure_withholds_ack_and_retains_actual_root_lease() {
        let root =
            std::env::temp_dir().join(format!("sqlite-close-failure-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&root).unwrap();
        let lock = root.join("root.lock");
        let lease = std::fs::File::create(&lock).unwrap();
        lease.lock().unwrap();
        let probe = std::fs::File::open(&lock).unwrap();
        let connection = rusqlite::Connection::open(root.join("state.db")).unwrap();
        // SQLite refuses close with an unfinalized statement. The genuine
        // SQLITE_BUSY result must not become a positive terminal receipt.
        std::mem::forget(connection.prepare("SELECT 1").unwrap());
        let sentinel = root.join("writer.lock");
        std::fs::write(&sentinel, []).unwrap();
        let writer = crate::store::state_machine::sqlite::writer::spawn_writer(
            connection,
            1,
            sentinel.to_string_lossy().into_owned(),
            false,
            false,
            #[cfg(feature = "backup")]
            30,
            crate::applied_mark::AppliedMark::new::<&str>(&[]),
        );
        let mut owner = super::StartupStorageOwner::new(true);
        owner.retain(Some(std::sync::Arc::new(lease)));
        owner.protect_writer(writer.clone());
        let super::StorageCleanup { work, claim } = owner.cleanup.pop().unwrap();
        drop(owner);
        assert!(
            work.await.is_err(),
            "a real SQLite close failure drops the ACK"
        );
        drop(claim);
        assert!(
            probe.try_lock().is_err(),
            "actual directory lease remains held"
        );
        assert!(
            sentinel.exists(),
            "failed close preserves crash recovery evidence"
        );
        // The deliberately leaked statement and root lease live until this
        // isolated test process exits. Do not unlink their guarded files.
        drop(probe);
    }

    #[tokio::test]
    async fn k06_staged_wal_timer_panic_drains_actual_writer_before_error() {
        use crate::store::state_machine::sqlite::TypeConfigSqlite;
        let root = std::env::temp_dir().join(format!(
            "k06-wal-panic-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = root.to_string_lossy().into_owned();
        // A real zero interval panics after the real writer thread starts.
        // The staged blocking owner must finish that writer, not abort it.
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            super::start_wal::<TypeConfigSqlite>(
                path.clone(),
                hiqlite_wal::LogSync::IntervalMillis(0),
                1024 * 1024,
                true,
                None,
            ),
        )
        .await
        .expect("bounded constructor refusal");
        assert!(result.is_err(), "timer panic must remain a refusal");
        // Reopening the SAME real directory proves the old writer released
        // its OS lock; success alone or a vanished requesting task does not.
        let replacement = hiqlite_wal::LogStore::<TypeConfigSqlite>::start(
            path,
            hiqlite_wal::LogSync::Immediate,
            1024 * 1024,
        )
        .await
        .expect("actual writer lock released after panic");
        replacement
            .shutdown_handle()
            .shutdown()
            .await
            .expect("replacement writer drained");
        std::fs::remove_dir_all(root).expect("remove exact owned test directory");
    }
}
