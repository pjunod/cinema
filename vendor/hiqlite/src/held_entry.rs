//! Plurx patch 44: what a node does while it holds a committed entry its own
//! storage refuses (patch 43).
//!
//! Such a node cannot apply, so it must not lead: a leader answers a write only
//! once it has applied it. The state machine publishes the hold here. While it
//! lasts, this node refuses an election trigger and campaigns
//! [`HELD_ELECTION_DELAY`] later than its election timeout, so every healthy
//! voter goes first. It can still campaign then, because its log may be the only
//! one long enough to win; as the leader it is moved off again by the handoff
//! the embedder runs (`plurx_core::cluster::membership`).

use crate::store::state_machine::sqlite::TypeConfigSqlite;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

/// Longer than any voter's leader lease plus election timeout, twice over at
/// Plurx's timings (4 s + 4 s), so a healthy voter that loses one round still
/// goes before a held one.
pub const HELD_ELECTION_DELAY: Duration = Duration::from_secs(16);

/// The committed entry this node's storage refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldEntry {
    pub index: u64,
    /// When its first attempt began, or that of an earlier entry if storage
    /// has refused entries again and again since ([`HELD_RECURRENCE`]).
    pub since: Instant,
}

/// Storage that accepts an entry and refuses another within this time has not
/// recovered. A nearly full disk can take each entry after a few seconds; the
/// hold then counts as one, so such a node still gives up leadership.
const HELD_RECURRENCE: Duration = Duration::from_secs(10);

/// When the last hold began and ended.
pub(crate) type LastHold = Arc<Mutex<Option<(Instant, Instant)>>>;

/// Publishes one hold until it drops: the entry applied, or the node stops.
#[derive(Debug)]
pub(crate) struct Holding {
    held: watch::Sender<Option<HeldEntry>>,
    last: LastHold,
    since: Instant,
}

impl Holding {
    pub(crate) fn new(
        held: &watch::Sender<Option<HeldEntry>>,
        last: &LastHold,
        mut entry: HeldEntry,
    ) -> Self {
        if let Some((since, ended)) = *last.lock().unwrap() {
            if entry.since < ended + HELD_RECURRENCE {
                entry.since = since;
            }
        }
        held.send_replace(Some(entry));
        Self {
            held: held.clone(),
            last: last.clone(),
            since: entry.since,
        }
    }
}

impl Drop for Holding {
    fn drop(&mut self) {
        *self.last.lock().unwrap() = Some((self.since, Instant::now()));
        self.held.send_replace(None);
    }
}

/// Runs until the state machine is gone.
pub(crate) async fn delay_elections_while_held(
    raft: openraft::Raft<TypeConfigSqlite>,
    mut held: watch::Receiver<Option<HeldEntry>>,
) {
    loop {
        if held.borrow_and_update().is_some() {
            raft.runtime_config().elect_delay(HELD_ELECTION_DELAY);
        } else {
            // Not between two holds of the same trouble.
            match tokio::time::timeout(HELD_RECURRENCE, held.changed()).await {
                Ok(Ok(())) => continue,
                Ok(Err(_)) => return,
                Err(_) => raft.runtime_config().elect_delay(Duration::ZERO),
            }
        }
        if held.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn entries_refused_one_after_another_are_one_hold() {
        let held = watch::channel(None).0;
        let last = LastHold::default();
        let first = Instant::now();
        for index in 0..4 {
            let entry = HeldEntry {
                index,
                since: Instant::now(),
            };
            let holding = Holding::new(&held, &last, entry);
            let published = held.borrow().expect("published");
            assert_eq!((published.index, published.since), (index, first));
            tokio::time::advance(Duration::from_secs(4)).await;
            drop(holding);
            assert!(held.borrow().is_none());
        }
        tokio::time::advance(HELD_RECURRENCE).await;
        let since = Instant::now();
        let _holding = Holding::new(&held, &last, HeldEntry { index: 9, since });
        assert_eq!(held.borrow().expect("published").since, since);
    }
}
