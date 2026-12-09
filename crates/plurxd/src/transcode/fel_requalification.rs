//! This node's stale-FEL titles, dispatched one at a time.
//!
//! A reconstruction, recipe or encoder-class change leaves titles holding no
//! verdict for this node's FEL identity. The stale-FEL pass lists them; the
//! title loop then gives each one a targeted turn that requests the
//! measurement and claims it in the same turn
//! (`TitleDispatch::Requalify`), as the native FEL prewarm does. A request
//! issued without its own turn waits behind the maintenance walk and lapses
//! at its waiter deadline before the walk reaches it.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// How long this node leaves a stale title whose turn could not start
/// (admission busy, its job held by another node), as a Prepare request.
pub(crate) const REQUALIFY_BACKOFF: Duration = Duration::from_secs(30);

/// How long after a started measurement this node leaves the same title
/// when it is still stale: the measurement ended without settling (a
/// transient failure, or a live play took the slot). A deterministic refusal
/// is stored and ends staleness; this bounds the retries of the rest.
pub(crate) const REQUALIFY_RETRY: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Debug, Default)]
pub(crate) struct FelRequalification {
    /// The last stale listing, oldest title revision first, less the titles
    /// already started.
    queue: VecDeque<i64>,
    /// Titles whose measurement turn started here, and when.
    started: HashMap<i64, Instant>,
    /// Titles whose turn could not start, until when they wait.
    deferred: HashMap<i64, Instant>,
}

impl FelRequalification {
    /// Replace the listing with the stale pass's current one. A title no
    /// longer listed (measured, refused, or the setting turned off) is
    /// dropped; one started within [`REQUALIFY_RETRY`] is not listed again.
    pub(crate) fn replace(&mut self, titles: Vec<i64>, now: Instant) {
        self.started
            .retain(|_, at| now.saturating_duration_since(*at) < REQUALIFY_RETRY);
        self.deferred
            .retain(|file_id, until| *until > now && titles.contains(file_id));
        self.queue = titles
            .into_iter()
            .filter(|file_id| !self.started.contains_key(file_id))
            .collect();
    }

    /// The next title to dispatch: the oldest listed one not waiting out a
    /// backoff. It stays listed until its turn starts.
    pub(crate) fn next(&mut self, now: Instant) -> Option<i64> {
        self.deferred.retain(|_, until| *until > now);
        self.queue
            .iter()
            .copied()
            .find(|file_id| !self.deferred.contains_key(file_id))
    }

    /// `file_id`'s turn started: drop it from the listing.
    pub(crate) fn started(&mut self, file_id: i64, now: Instant) {
        self.queue.retain(|id| *id != file_id);
        self.deferred.remove(&file_id);
        self.started.insert(file_id, now);
    }

    /// `file_id`'s turn could not start: try the next title first.
    pub(crate) fn defer(&mut self, file_id: i64, now: Instant) {
        self.deferred.insert(file_id, now + REQUALIFY_BACKOFF);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_dispatched_oldest_first_and_once_each() {
        let now = Instant::now();
        let mut queue = FelRequalification::default();
        queue.replace(vec![7, 3, 9], now);
        assert_eq!(queue.next(now), Some(7));
        // Not started yet: a repeated tick offers the same title again.
        assert_eq!(queue.next(now), Some(7));
        queue.started(7, now);
        assert_eq!(queue.next(now), Some(3));
        queue.started(3, now);
        queue.started(9, now);
        assert_eq!(queue.next(now), None);
        // The next pass still lists them while their measurements run (or
        // the job ended without a verdict): none is dispatched again.
        queue.replace(vec![7, 3, 9], now + Duration::from_secs(600));
        assert_eq!(queue.next(now + Duration::from_secs(600)), None);
    }

    #[test]
    fn a_title_that_could_not_start_waits_while_the_next_one_goes() {
        let now = Instant::now();
        let mut queue = FelRequalification::default();
        queue.replace(vec![1, 2], now);
        queue.defer(1, now);
        assert_eq!(queue.next(now), Some(2));
        queue.started(2, now);
        assert_eq!(queue.next(now), None);
        assert_eq!(queue.next(now + REQUALIFY_BACKOFF), Some(1));
    }

    #[test]
    fn a_still_stale_title_is_retried_after_the_retry_interval() {
        let now = Instant::now();
        let mut queue = FelRequalification::default();
        queue.replace(vec![5], now);
        queue.started(5, now);
        let later = now + REQUALIFY_RETRY;
        queue.replace(vec![5], later);
        assert_eq!(queue.next(later), Some(5));
    }

    #[test]
    fn a_title_the_pass_no_longer_lists_is_dropped() {
        let now = Instant::now();
        let mut queue = FelRequalification::default();
        queue.replace(vec![4, 6], now);
        queue.defer(4, now);
        queue.replace(vec![6], now);
        assert_eq!(queue.next(now), Some(6));
        queue.replace(Vec::new(), now);
        assert_eq!(queue.next(now), None);
    }
}
