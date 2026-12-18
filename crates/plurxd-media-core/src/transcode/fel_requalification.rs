//! This node's stale-FEL titles, dispatched one at a time.
//!
//! A reconstruction, recipe or encoder-class change leaves titles holding no
//! verdict for this node's FEL identity. The stale-FEL pass lists them; the
//! title loop then gives each one a targeted turn that requests the
//! measurement and claims it in the same turn
//! (`TitleDispatch::Requalify`), as the native FEL prewarm does. The reopen
//! has no deadline: it is this node's maintenance work, claimable only here,
//! and its claim waits for a source reader like any other maintenance job.
//! (A 30-minute reopen lapsed unclaimed behind the per-root reader cap on
//! 2026-12-10, after which any node's walk could take the title and measure
//! its own recipe instead of this node's.)

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

/// How long this node leaves a stale title whose turn could not start
/// (admission busy, its job held by another node), as a Prepare request.
pub(crate) const REQUALIFY_BACKOFF: Duration = Duration::from_secs(30);

/// How long after a started measurement this node leaves the same title
/// when it is still stale: the measurement ended without settling (a
/// transient failure). A deterministic refusal is stored and ends
/// staleness; this bounds the retries of the rest. A title the request
/// cannot reopen at all (conversion off, the file unreadable here) waits
/// as long.
pub(crate) const REQUALIFY_RETRY: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Debug, Default)]
pub(crate) struct FelRequalification {
    /// The last stale listing, oldest title revision first, less the titles
    /// already attempted; resumed titles go first.
    queue: VecDeque<i64>,
    /// Titles attempted here (measurement started, or no reopen possible),
    /// and when.
    attempted: HashMap<i64, Instant>,
    /// Titles whose turn could not start, until when they wait.
    deferred: HashMap<i64, Instant>,
    /// Titles whose measurement yielded: their reopen stays queued for this
    /// node until a turn claims it again.
    resume: HashSet<i64>,
}

impl FelRequalification {
    /// Replace the listing with the stale pass's current one. A title no
    /// longer listed (measured, refused, or the setting turned off) is
    /// dropped unless its yielded measurement is waiting to resume; one
    /// attempted within [`REQUALIFY_RETRY`] is not listed again.
    pub(crate) fn replace(&mut self, titles: Vec<i64>, now: Instant) {
        self.attempted
            .retain(|_, at| now.saturating_duration_since(*at) < REQUALIFY_RETRY);
        self.deferred.retain(|file_id, until| {
            *until > now && (titles.contains(file_id) || self.resume.contains(file_id))
        });
        let mut resumed: Vec<i64> = self
            .queue
            .iter()
            .copied()
            .filter(|file_id| self.resume.contains(file_id))
            .collect();
        let mut rest: Vec<i64> = self.resume.iter().copied().collect();
        rest.sort_unstable();
        for file_id in rest {
            if !resumed.contains(&file_id) {
                resumed.push(file_id);
            }
        }
        self.queue = resumed.into_iter().collect();
        for file_id in titles {
            if !self.attempted.contains_key(&file_id) && !self.queue.contains(&file_id) {
                self.queue.push_back(file_id);
            }
        }
    }

    /// The next title to dispatch: the first listed one not waiting out a
    /// backoff. It stays listed until its turn starts.
    pub(crate) fn next(&mut self, now: Instant) -> Option<i64> {
        self.deferred.retain(|_, until| *until > now);
        self.queue
            .iter()
            .copied()
            .find(|file_id| !self.deferred.contains_key(file_id))
    }

    /// `file_id`'s measurement started, or its request reopened nothing:
    /// drop it from the listing for [`REQUALIFY_RETRY`].
    pub(crate) fn attempted(&mut self, file_id: i64, now: Instant) {
        self.queue.retain(|id| *id != file_id);
        self.deferred.remove(&file_id);
        self.resume.remove(&file_id);
        self.attempted.insert(file_id, now);
    }

    /// `file_id`'s turn could not start: try the next title first.
    pub(crate) fn defer(&mut self, file_id: i64, now: Instant) {
        if self.queue.contains(&file_id) {
            self.deferred.insert(file_id, now + REQUALIFY_BACKOFF);
        }
    }

    /// `file_id`'s measurement yielded the lane (a probe or a viewer took
    /// it): its reopen stays queued for this node, so offer it first again
    /// until a turn claims it or finds nothing left to claim.
    pub(crate) fn yielded(&mut self, file_id: i64) {
        self.attempted.remove(&file_id);
        self.deferred.remove(&file_id);
        self.resume.insert(file_id);
        self.queue.retain(|id| *id != file_id);
        self.queue.push_front(file_id);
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
        queue.attempted(7, now);
        assert_eq!(queue.next(now), Some(3));
        queue.attempted(3, now);
        queue.attempted(9, now);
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
        queue.attempted(2, now);
        assert_eq!(queue.next(now), None);
        assert_eq!(queue.next(now + REQUALIFY_BACKOFF), Some(1));
    }

    #[test]
    fn a_still_stale_title_is_retried_after_the_retry_interval() {
        let now = Instant::now();
        let mut queue = FelRequalification::default();
        queue.replace(vec![5], now);
        queue.attempted(5, now);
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

    #[test]
    fn a_yielded_measurement_goes_first_until_a_turn_takes_it() {
        let now = Instant::now();
        let mut queue = FelRequalification::default();
        queue.replace(vec![1, 2], now);
        queue.attempted(1, now);
        queue.yielded(1);
        assert_eq!(queue.next(now), Some(1));
        // Its job is queued again, so the pass no longer lists it. Its
        // reopen has no deadline: hours later it still goes first.
        let pass = now + Duration::from_secs(600);
        queue.replace(vec![2], pass);
        assert_eq!(queue.next(pass), Some(1));
        let hours = now + Duration::from_secs(5 * 60 * 60);
        queue.replace(Vec::new(), hours);
        assert_eq!(queue.next(hours), Some(1));
        // A turn that claims it (or finds nothing left to claim) ends it.
        queue.attempted(1, hours);
        queue.replace(vec![2], hours);
        assert_eq!(queue.next(hours), Some(2));
    }

    #[test]
    fn deferring_a_title_already_attempted_does_not_relist_it() {
        let now = Instant::now();
        let mut queue = FelRequalification::default();
        queue.replace(vec![3], now);
        queue.attempted(3, now);
        queue.defer(3, now);
        assert_eq!(queue.next(now + REQUALIFY_BACKOFF), None);
    }
}
