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
    /// When its first attempt began.
    pub since: Instant,
}

/// Publishes one hold until it drops: the entry applied, or the node stops.
#[derive(Debug)]
pub(crate) struct Holding(watch::Sender<Option<HeldEntry>>);

impl Holding {
    pub(crate) fn new(held: &watch::Sender<Option<HeldEntry>>, entry: HeldEntry) -> Self {
        held.send_replace(Some(entry));
        Self(held.clone())
    }
}

impl Drop for Holding {
    fn drop(&mut self) {
        self.0.send_replace(None);
    }
}

/// Runs until the state machine is gone.
pub(crate) async fn delay_elections_while_held(
    raft: openraft::Raft<TypeConfigSqlite>,
    mut held: watch::Receiver<Option<HeldEntry>>,
) {
    loop {
        let delay = match *held.borrow_and_update() {
            Some(_) => HELD_ELECTION_DELAY,
            None => Duration::ZERO,
        };
        raft.runtime_config().elect_delay(delay);
        if held.changed().await.is_err() {
            return;
        }
    }
}
