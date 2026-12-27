//! Plurx patch 42: a read-only view of the database pinned at one log entry.
//!
//! [`crate::NodeConfig::applied_cut_table`] names one table. When the writer
//! commits an entry that inserted into it, it opens a read transaction before
//! it takes the next request, so the reader sees exactly what that entry left.
//! Every node applies the entry at the same log index, so the views of two
//! nodes are comparable. Later writes continue: they go to the WAL past the
//! pinned read mark.
//!
//! The pinned mark keeps SQLite from reusing the WAL, so whoever holds an
//! [`AppliedCut`] must bound how long it reads, and must stop when
//! [`AppliedCut::stopped`] says the image is being replaced or closed. The
//! writer pins nothing while no receiver exists or an earlier cut is held.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

/// The database as one log entry left it.
#[derive(Debug)]
pub struct AppliedCut {
    pub applied_index: u64,
    reader: rusqlite::Connection,
    stop: Arc<AtomicBool>,
}

impl AppliedCut {
    /// The pinned connection. Its read transaction ends when the cut drops.
    #[must_use]
    pub fn reader(&self) -> &rusqlite::Connection {
        &self.reader
    }

    /// The writer is replacing or closing this image: stop reading.
    #[must_use]
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
}

/// Receives this node's cuts. Dropping it ends the pinning.
#[derive(Debug)]
pub struct AppliedCutReceiver(flume::Receiver<AppliedCut>);

impl AppliedCutReceiver {
    /// The next cut, or `None` once the writer has gone or another receiver
    /// has taken over.
    pub async fn recv(&self) -> Option<AppliedCut> {
        self.0.recv_async().await.ok()
    }
}

#[derive(Debug, Default)]
pub(crate) struct AppliedCuts {
    table: Option<String>,
    /// Writer-local: the update hook saw an insert into `table`.
    inserted: AtomicBool,
    receiver: Mutex<Option<flume::Sender<AppliedCut>>>,
    /// The stop flag of the last cut; dead once its holder has dropped it.
    held: Mutex<Weak<AtomicBool>>,
}

impl AppliedCuts {
    pub(crate) fn new(table: Option<&str>) -> Self {
        Self {
            table: table.map(str::to_owned),
            ..Self::default()
        }
    }

    pub(crate) fn subscribe(&self) -> AppliedCutReceiver {
        let (tx, rx) = flume::bounded(1);
        *self.receiver.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx);
        AppliedCutReceiver(rx)
    }

    pub(crate) fn note_insert(&self, table: &str) {
        if self.table.as_deref() == Some(table) {
            self.inserted.store(true, Ordering::Relaxed);
        }
    }

    /// Called by the writer after each entry, before it takes the next one.
    /// `committed` is false when the entry failed and its inserts are gone.
    pub(crate) fn pin(
        &self,
        writer: &rusqlite::Connection,
        applied_index: Option<u64>,
        committed: bool,
    ) {
        if !self.inserted.swap(false, Ordering::Relaxed) || !committed {
            return;
        }
        let (Some(applied_index), Some(receiver)) = (
            applied_index,
            self.receiver
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        ) else {
            return;
        };
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if receiver.is_disconnected() || held.strong_count() > 0 {
            tracing::warn!(applied_index, "no read cut pinned: nobody can take it");
            return;
        }
        match open_pinned_reader(writer) {
            Ok(reader) => {
                let stop = Arc::new(AtomicBool::new(false));
                *held = Arc::downgrade(&stop);
                let _ = receiver.try_send(AppliedCut {
                    applied_index,
                    reader,
                    stop,
                });
            }
            Err(error) => tracing::warn!(applied_index, %error, "could not pin a read cut"),
        }
    }

    /// The image is about to be replaced or closed.
    pub(crate) fn stop(&self) {
        let held = self
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade();
        if let Some(stop) = held {
            stop.store(true, Ordering::Release);
        }
    }
}

/// A read-only connection holding a WAL read mark at the writer's last commit.
pub(crate) fn open_pinned_reader(
    writer: &rusqlite::Connection,
) -> Result<rusqlite::Connection, rusqlite::Error> {
    // Outside WAL mode an open read transaction would block the writer.
    let journal: String = writer.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
    if !journal.eq_ignore_ascii_case("wal") {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let reader = rusqlite::Connection::open_with_flags(
        writer
            .path()
            .ok_or(rusqlite::Error::InvalidPath(std::path::PathBuf::new()))?,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    reader.execute_batch("BEGIN")?;
    // BEGIN alone is deferred. The first read establishes the exact WAL read
    // mark while the single writer still owns the cut.
    let _: i64 = reader.query_row("SELECT COUNT(*) FROM sqlite_schema", [], |row| row.get(0))?;
    Ok(reader)
}
