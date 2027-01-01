//! Plurx patch 2: the worker reads what it applies, a bounded chunk at a time.

use std::fmt::Debug;
use std::io::Cursor;
use std::ops::Bound;
use std::ops::RangeBounds;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::sync::Semaphore;

use crate::core::notify::Notify;
use crate::core::sm::handle::Handle;
use crate::core::sm::worker::Worker;
use crate::core::sm::ApplyRange;
use crate::core::sm::Command;
use crate::core::sm::Response;
use crate::engine::testing::UTConfig;
use crate::testing::blank_ent;
use crate::testing::log_id;
use crate::Entry;
use crate::LogId;
use crate::RaftLogReader;
use crate::RaftSnapshotBuilder;
use crate::storage::RaftStateMachine;
use crate::Snapshot;
use crate::SnapshotMeta;
use crate::StorageError;
use crate::StoredMembership;

/// A log of `0..len`, returning at most `limit` entries a read.
struct Log {
    len: u64,
    limit: u64,
    read: Arc<AtomicU64>,
}

impl RaftLogReader<UTConfig> for Log {
    async fn try_get_log_entries<RB: RangeBounds<u64> + Clone + Debug + Send>(
        &mut self,
        range: RB,
    ) -> Result<Vec<Entry<UTConfig>>, StorageError<u64>> {
        let (Bound::Included(start), Bound::Excluded(end)) = (range.start_bound(), range.end_bound()) else {
            panic!("a half-open range");
        };
        let entries = (*start..*end).filter(|i| *i < self.len).map(|i| blank_ent(1, 1, i)).collect::<Vec<_>>();
        self.read.fetch_add(entries.len() as u64, Ordering::SeqCst);
        Ok(entries)
    }

    async fn limited_get_log_entries(&mut self, start: u64, end: u64) -> Result<Vec<Entry<UTConfig>>, StorageError<u64>> {
        self.try_get_log_entries(start..end.min(start.saturating_add(self.limit))).await
    }
}

/// Applies a chunk per permit.
struct Gated(Arc<Semaphore>);

impl RaftSnapshotBuilder<UTConfig> for Gated {
    async fn build_snapshot(&mut self) -> Result<Snapshot<UTConfig>, StorageError<u64>> {
        unreachable!()
    }
}

impl RaftStateMachine<UTConfig> for Gated {
    type SnapshotBuilder = Self;

    async fn applied_state(&mut self) -> Result<(Option<LogId<u64>>, StoredMembership<u64, ()>), StorageError<u64>> {
        unreachable!()
    }

    async fn apply<I>(&mut self, entries: I) -> Result<Vec<()>, StorageError<u64>>
    where
        I: IntoIterator<Item = Entry<UTConfig>> + Send,
        I::IntoIter: Send,
    {
        let n = entries.into_iter().count();
        self.0.acquire().await.expect("open").forget();
        Ok(vec![(); n])
    }

    async fn get_snapshot_builder(&mut self) -> Self::SnapshotBuilder {
        unreachable!()
    }

    async fn begin_receiving_snapshot(&mut self) -> Result<Box<Cursor<Vec<u8>>>, StorageError<u64>> {
        unreachable!()
    }

    async fn install_snapshot(
        &mut self,
        _meta: &SnapshotMeta<u64, ()>,
        _snapshot: Box<Cursor<Vec<u8>>>,
    ) -> Result<(), StorageError<u64>> {
        unreachable!()
    }

    async fn get_current_snapshot(&mut self) -> Result<Option<Snapshot<UTConfig>>, StorageError<u64>> {
        unreachable!()
    }
}

struct Fixture {
    handle: Handle<UTConfig>,
    results: mpsc::UnboundedReceiver<Notify<UTConfig>>,
    gate: Arc<Semaphore>,
    read: Arc<AtomicU64>,
}

fn fixture(len: u64, limit: u64) -> Fixture {
    let read = Arc::new(AtomicU64::new(0));
    let gate = Arc::new(Semaphore::new(0));
    let (tx, results) = mpsc::unbounded_channel();
    let log = Log {
        len,
        limit,
        read: read.clone(),
    };
    Fixture {
        handle: Worker::spawn(Gated(gate.clone()), log, tx),
        results,
        gate,
        read,
    }
}

fn apply(seq: u64, since: u64, upto: u64) -> Command<UTConfig> {
    Command::apply(ApplyRange {
        seq,
        since,
        upto: log_id(1, 1, upto),
    })
}

/// `(whether the command is finished, since, end)`
async fn next(results: &mut mpsc::UnboundedReceiver<Notify<UTConfig>>) -> Result<(bool, u64, u64), StorageError<u64>> {
    let Some(Notify::StateMachine { command_result }) = results.recv().await else {
        panic!("a state machine result");
    };
    Ok(match command_result.result? {
        Response::ApplyPart(part) => (false, part.since, part.end),
        Response::Apply(last) => (true, last.since, last.end),
        other => panic!("an apply result: {other:?}"),
    })
}

#[tokio::test]
async fn a_state_machine_that_cannot_apply_holds_one_chunk() {
    let mut f = fixture(100_000, u64::MAX);
    f.handle.send(apply(1, 0, 99_999)).expect("worker");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(f.read.load(Ordering::SeqCst), 64, "only the chunk being applied is in memory");

    f.gate.add_permits(1);
    assert_eq!(next(&mut f.results).await, Ok((false, 0, 64)));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(f.read.load(Ordering::SeqCst), 128);
}

#[tokio::test]
async fn a_range_is_applied_whole_whatever_the_reader_returns_at_once() {
    let mut f = fixture(10, 3);
    f.gate.add_permits(100);
    f.handle.send(apply(1, 2, 9)).expect("worker");
    assert_eq!(next(&mut f.results).await, Ok((false, 2, 5)));
    assert_eq!(next(&mut f.results).await, Ok((false, 5, 8)));
    assert_eq!(next(&mut f.results).await, Ok((true, 8, 10)));
}

#[tokio::test]
async fn a_committed_entry_missing_from_the_log_stops_the_node() {
    let mut f = fixture(5, 3);
    f.gate.add_permits(100);
    f.handle.send(apply(1, 0, 9)).expect("worker");
    assert_eq!(next(&mut f.results).await, Ok((false, 0, 3)));
    assert_eq!(next(&mut f.results).await, Ok((false, 3, 5)));
    let error = next(&mut f.results).await.expect_err("the entry must not be passed over");
    assert!(error.to_string().contains("are not in the log"), "{error}");
}
