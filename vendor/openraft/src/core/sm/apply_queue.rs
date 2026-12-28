//! Plurx patch 2: the committed entries this node has still to apply, as index ranges.
//!
//! OpenRaft reads each commit's entries at once and queues them on the unbounded channel to the
//! state machine worker. While the state machine cannot apply, for example because a disk is
//! full, that queue holds every later entry in memory. This queue holds log positions instead:
//! at most one range is with the worker, plus one per other state machine command queued behind
//! it, and everything committed meanwhile is one pending range. The worker reads the entries when
//! it applies them.

use crate::core::sm::CommandSeq;
use crate::LogId;
use crate::NodeId;

/// The committed entries `since..=upto.index`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApplyRange<NID: NodeId> {
    /// The newest commit command this range covers.
    pub(crate) seq: CommandSeq,
    pub(crate) since: u64,
    pub(crate) upto: LogId<NID>,
}

#[derive(Debug)]
pub(crate) struct ApplyQueue<NID: NodeId> {
    /// The last range given to the worker, until its result arrives.
    sent: Option<CommandSeq>,
    pending: Option<ApplyRange<NID>>,
    /// The last snapshot install given to the worker, until its result arrives.
    installing: Option<CommandSeq>,
}

impl<NID: NodeId> Default for ApplyQueue<NID> {
    fn default() -> Self {
        Self {
            sent: None,
            pending: None,
            installing: None,
        }
    }
}

/// Each method returning a range obliges the caller to send it to the worker.
impl<NID: NodeId> ApplyQueue<NID> {
    /// Entries were committed.
    #[must_use]
    pub(crate) fn push(&mut self, range: ApplyRange<NID>) -> Option<ApplyRange<NID>> {
        self.pending = Some(match self.pending.take() {
            None => range,
            Some(pending) => {
                debug_assert_eq!(pending.upto.index + 1, range.since, "commits are contiguous");
                ApplyRange {
                    since: pending.since,
                    ..range
                }
            }
        });
        if self.sent.is_none() {
            self.flush()
        } else {
            None
        }
    }

    /// Another state machine command follows: what was committed before it is applied before it.
    #[must_use]
    pub(crate) fn flush(&mut self) -> Option<ApplyRange<NID>> {
        let range = self.pending.take()?;
        self.sent = Some(range.seq);
        Some(range)
    }

    /// The worker applied the whole range that carries `seq`.
    #[must_use]
    pub(crate) fn applied(&mut self, seq: CommandSeq) -> Option<ApplyRange<NID>> {
        if self.sent != Some(seq) {
            return None;
        }
        self.sent = None;
        self.flush()
    }

    /// A snapshot install was given to the worker, behind every range flushed before it.
    pub(crate) fn install_sent(&mut self, seq: CommandSeq) {
        self.installing = Some(seq);
    }

    pub(crate) fn installed(&mut self, seq: CommandSeq) {
        if self.installing == Some(seq) {
            self.installing = None;
        }
    }

    /// An install purges the log it covers, which the ranges before it may still have to read. No
    /// other purge has to wait: a snapshot built here covers only entries already applied, though
    /// their result may not have arrived yet.
    pub(crate) fn is_installing(&self) -> bool {
        self.installing.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::ApplyQueue;
    use super::ApplyRange;
    use crate::testing::log_id;

    fn range(seq: u64, since: u64, upto: u64) -> ApplyRange<u64> {
        ApplyRange {
            seq,
            since,
            upto: log_id(1, 1, upto),
        }
    }

    #[test]
    fn commits_behind_a_range_that_is_not_applied_stay_one_range() {
        let mut queue = ApplyQueue::default();
        assert_eq!(queue.push(range(1, 0, 4)), Some(range(1, 0, 4)));
        for i in 0..10_000 {
            assert_eq!(queue.push(range(2 + i, 5 + i, 5 + i)), None);
        }
        assert_eq!(queue.applied(1), Some(range(10_001, 5, 10_004)));
        assert_eq!(queue.applied(10_001), None);
        assert_eq!(queue.push(range(10_002, 10_005, 10_005)), Some(range(10_002, 10_005, 10_005)));
    }

    #[test]
    fn only_a_snapshot_install_delays_a_purge() {
        let mut queue = ApplyQueue::default();
        let _ = queue.push(range(1, 0, 4));
        let _ = queue.push(range(2, 5, 9));
        assert!(!queue.is_installing(), "a purge after a snapshot built here never waits");
        assert_eq!(queue.flush(), Some(range(2, 5, 9)));
        queue.install_sent(3);
        assert_eq!(queue.applied(2), None);
        assert!(queue.is_installing());
        queue.installed(3);
        assert!(!queue.is_installing());
    }

    #[test]
    fn another_command_follows_the_commits_before_it() {
        let mut queue = ApplyQueue::default();
        assert_eq!(queue.flush(), None);
        assert_eq!(queue.push(range(1, 0, 0)), Some(range(1, 0, 0)));
        assert_eq!(queue.push(range(2, 1, 1)), None);
        assert_eq!(queue.flush(), Some(range(2, 1, 1)));
        // seq 3 is the other command. The older range's result does not free the queue.
        assert_eq!(queue.push(range(4, 2, 2)), None);
        assert_eq!(queue.applied(1), None);
        assert_eq!(queue.applied(2), Some(range(4, 2, 2)));
    }
}
