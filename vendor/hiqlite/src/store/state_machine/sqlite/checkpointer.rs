//! Copies the write-ahead log into the database off the apply path (Plurx
//! patch 49).
//!
//! SQLite's automatic checkpoint runs inside the commit that fills the log. It
//! rewrites thousands of pages, and when other processes keep the disk busy
//! the kernel makes those writes wait, so one small replicated apply could
//! take over a second and delay every leader proof queued behind it. Here the
//! writer only signals; a second connection on its own thread does the copy.
//! SQLite allows that beside a writer, which starts the log again from the
//! beginning at the first commit after a complete copy that no reader holds.
//!
//! The writer checkpoints inline as well once the log is [`INLINE_FACTOR`]
//! times the threshold, in case the copier's passes fail. That is far above
//! what a snapshot's read mark holds back, because the first apply after the
//! mark is released would otherwise copy that whole backlog. An inline attempt
//! does nothing while the copier is running.
use rusqlite::hooks::Wal;
use std::cell::RefCell;
use std::thread::JoinHandle;
use tracing::{debug, warn};

/// Log pages before a checkpoint is asked for.
pub(super) const THRESHOLD_PAGES: i64 = 4_000;
/// Multiple of the threshold at which the writer checkpoints for itself.
const INLINE_FACTOR: i64 = 16;
/// Bytes of log file to keep between rounds. Cutting the file back makes each
/// round allocate its blocks again, which waits on the filesystem's journal;
/// overwriting kept blocks does not. Two rounds of pages, each with a 24-byte
/// frame header, leave room for the commits made during a copy and stay under
/// the 32 MiB that snapshot admission always allows for the log.
pub(super) const KEPT_LOG_BYTES: i64 = THRESHOLD_PAGES * 2 * (4_096 + 24);

struct Signal {
    wake: flume::Sender<()>,
    threshold: i64,
    #[cfg(test)]
    inline_checkpoints: usize,
}

thread_local! {
    /// The commit hook is a plain function, so the writer thread's signal
    /// lives beside it. Every commit of the writer runs on that thread.
    static SIGNAL: RefCell<Option<Signal>> = const { RefCell::new(None) };
}

/// Runs on the writer's thread; dropping it waits for a copy in progress.
pub(super) struct Checkpointer {
    thread: Option<JoinHandle<()>>,
}

impl Checkpointer {
    /// Take over the automatic checkpoint of `writer`, which must be used on
    /// the calling thread only. Keeps the threshold the connection had, and
    /// leaves a connection with no automatic checkpoint, or one the copier
    /// cannot be started for, as it is.
    pub(super) fn start(writer: &rusqlite::Connection) -> Option<Self> {
        match Self::try_start(writer) {
            Ok(started) => started,
            Err(error) => {
                warn!(%error, "checkpoints stay on the SQL writer");
                None
            }
        }
    }

    fn try_start(
        writer: &rusqlite::Connection,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let threshold: i64 = writer.query_row("PRAGMA wal_autocheckpoint", [], |row| row.get(0))?;
        let Some(path) = writer.path().filter(|path| !path.is_empty()) else {
            return Ok(None);
        };
        if threshold <= 0 {
            return Ok(None);
        }
        let copier = rusqlite::Connection::open(path)?;
        // As on the writer: after a crash the image is rebuilt from the log.
        copier.pragma_update(None, "synchronous", "OFF")?;
        let (wake, woken) = flume::bounded(1);
        let thread = std::thread::Builder::new()
            .name("sql-checkpoint".into())
            .spawn(move || {
                let mut failing = false;
                while woken.recv().is_ok() {
                    failing = !checkpoint(&copier, failing);
                }
            })?;
        SIGNAL.set(Some(Signal {
            wake,
            threshold,
            #[cfg(test)]
            inline_checkpoints: 0,
        }));
        // Replaces the automatic checkpoint, which is itself this hook.
        writer.wal_hook(Some(committed));
        Ok(Some(Self {
            thread: Some(thread),
        }))
    }
}

impl Drop for Checkpointer {
    fn drop(&mut self) {
        // Dropping the sender ends the thread's loop.
        SIGNAL.set(None);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            warn!("the checkpoint thread panicked");
        }
    }
}

/// Returns whether the pass ran. Warns once for a run of failures.
fn checkpoint(copier: &rusqlite::Connection, failing: bool) -> bool {
    let result = copier.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
        Ok((row.get::<_, i64>(1)?, row.get::<_, i64>(2)?))
    });
    match &result {
        Ok((log, copied)) => debug!(log, copied, "checkpointed the write-ahead log"),
        // The next commit asks again, and the writer's own bound remains.
        Err(error) if failing => debug!(%error, "checkpoint off the SQL writer still fails"),
        Err(error) => warn!(%error, "checkpoint off the SQL writer failed"),
    }
    result.is_ok()
}

/// A commit left `pages` in the log. Its outcome is already decided, so like
/// SQLite's own automatic checkpoint this reports nothing back to it.
fn committed(wal: &Wal, pages: std::ffi::c_int) -> rusqlite::Result<()> {
    let pages = i64::from(pages);
    SIGNAL.with_borrow_mut(|signal| {
        let Some(signal) = signal else {
            return;
        };
        if pages >= signal.threshold {
            // Full means a wake-up is already waiting.
            let _ = signal.wake.try_send(());
        }
        if pages >= signal.threshold.saturating_mul(INLINE_FACTOR) {
            #[cfg(test)]
            {
                signal.inline_checkpoints += 1;
            }
            let _ = wal.checkpoint();
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    struct Fixture {
        root: std::path::PathBuf,
        writer: rusqlite::Connection,
    }

    impl Fixture {
        fn new(threshold: i64) -> Self {
            let root =
                std::env::temp_dir().join(format!("hiqlite-checkpoint-{}", uuid::Uuid::now_v7()));
            std::fs::create_dir_all(&root).unwrap();
            let writer = rusqlite::Connection::open(root.join("live.db")).unwrap();
            writer
                .execute_batch(&format!(
                    "PRAGMA journal_mode=WAL; PRAGMA synchronous=OFF;
                     PRAGMA journal_size_limit={KEPT_LOG_BYTES};
                     PRAGMA wal_autocheckpoint={threshold};
                     CREATE TABLE pages (id INTEGER PRIMARY KEY, payload BLOB);"
                ))
                .unwrap();
            Self { root, writer }
        }

        /// One commit of at least two pages.
        fn commit(&self) {
            self.writer
                .execute("INSERT INTO pages(payload) VALUES (zeroblob(8192))", [])
                .unwrap();
        }

        fn remove(self) {
            self.writer.close().unwrap();
            std::fs::remove_dir_all(self.root).unwrap();
        }

        fn bytes(&self, file: &str) -> u64 {
            std::fs::metadata(self.root.join(file)).map_or(0, |file| file.len())
        }
    }

    fn inline_checkpoints() -> usize {
        SIGNAL.with_borrow(|signal| signal.as_ref().unwrap().inline_checkpoints)
    }

    #[test]
    fn the_copy_runs_off_the_writer_and_the_log_is_reused_at_its_size() {
        let fixture = Fixture::new(40);
        let checkpointer = Checkpointer::start(&fixture.writer).expect("a file database");
        let header = |file: &str| {
            let bytes = std::fs::read(fixture.root.join(file)).unwrap();
            bytes[16..24].to_vec()
        };
        fixture.commit();
        let first_round = header("live.db-wal");
        // A commit after a complete copy starts the log again under new salts.
        // Each commit changes its page, because SQLite logs nothing otherwise.
        // Waiting between commits gives the copier its turn on a busy host;
        // staying under the inline bound leaves the copy to nobody else.
        let deadline = Instant::now() + Duration::from_secs(60);
        while header("live.db-wal") == first_round {
            assert!(Instant::now() < deadline, "the log never started again");
            if fixture.bytes("live.db-wal") < 40 * 4_120 {
                fixture.commit();
            } else {
                std::thread::sleep(Duration::from_millis(20));
                fixture
                    .writer
                    .execute("UPDATE pages SET payload = randomblob(8) WHERE id = 1", [])
                    .unwrap();
            }
        }
        assert_eq!(inline_checkpoints(), 0);
        let log = fixture.bytes("live.db-wal");
        assert!(log >= 40 * 4_120, "the file was cut back to {log}");

        drop(checkpointer);
        let root = fixture.root.clone();
        fixture.writer.close().unwrap();
        assert!(!root.join("live.db-wal").exists(), "a connection is left");
        let reopened = rusqlite::Connection::open(root.join("live.db")).unwrap();
        let check: String = reopened
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(check, "ok");
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_writer_checkpoints_itself_once_the_log_passes_its_bound() {
        let fixture = Fixture::new(10);
        let checkpointer = Checkpointer::start(&fixture.writer).expect("a file database");
        // A reader's mark keeps the log from starting again.
        let reader = rusqlite::Connection::open(fixture.root.join("live.db")).unwrap();
        reader.execute_batch("BEGIN").unwrap();
        let _: i64 = reader
            .query_row("SELECT count(*) FROM pages", [], |row| row.get(0))
            .unwrap();
        for _ in 0..100 {
            fixture.commit();
        }
        assert!(inline_checkpoints() > 0);
        drop(reader);
        drop(checkpointer);
        fixture.remove();
    }

    #[test]
    fn a_connection_without_automatic_checkpoints_keeps_none() {
        let fixture = Fixture::new(0);
        assert!(Checkpointer::start(&fixture.writer).is_none());
        let memory = rusqlite::Connection::open_in_memory().unwrap();
        assert!(Checkpointer::start(&memory).is_none());
        fixture.remove();
    }
}
