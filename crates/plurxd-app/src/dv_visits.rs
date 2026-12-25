//! What this process remembers of the Dolby Vision rows that it looks at
//! again and again. A look at a film's folder can change the folder, and keeps
//! its disk awake, so a row that a look left as it was is given a rest.
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// So many looks in a row follow each other at once: most troubles are short.
const LOOKS_WITHOUT_REST: u32 = 3;
const FIRST_REST: Duration = Duration::from_secs(2 * 60);

/// The longest rest of a conversion that has not ended. Its film may be away
/// from its place.
pub(super) const CONVERSION_REST: Duration = Duration::from_secs(60 * 60);
/// The longest rest where only files that nobody needs are left.
pub(super) const LEFTOVER_REST: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum DvRow {
    Committed(i64),
    Conversion(i64),
    Guard(String),
}

struct Visits {
    /// All that the look depended on and that the database knows.
    revision: String,
    looks: u32,
    /// `None` is for good.
    until: Option<Instant>,
    said: Option<String>,
}

/// Losing this costs one look at each row, and a few until one that cannot
/// get on rests again.
#[derive(Default)]
pub(super) struct DvVisits(Mutex<HashMap<DvRow, Visits>>);

impl DvVisits {
    fn with<T>(&self, look: impl FnOnce(&mut HashMap<DvRow, Visits>) -> T) -> T {
        look(&mut self.0.lock().expect("Dolby Vision rows"))
    }

    pub(super) fn knows(&self, row: &DvRow) -> bool {
        self.with(|rows| rows.contains_key(row))
    }

    /// Whether to leave a row alone for now. A changed row is always due.
    pub(super) fn rests(&self, row: &DvRow, revision: &str) -> bool {
        self.with(|rows| {
            rows.get(row).is_some_and(|visits| {
                visits.revision == revision
                    && visits.until.is_none_or(|until| Instant::now() < until)
            })
        })
    }

    /// Nothing is left to be done for this revision of a row.
    pub(super) fn is_done(&self, row: DvRow, revision: String) {
        let done = Visits {
            revision,
            looks: 0,
            until: None,
            said: None,
        };
        self.with(|rows| rows.insert(row, done));
    }

    /// A look got nowhere, for this reason. Returns whether that is news.
    pub(super) fn got_nowhere(
        &self,
        row: DvRow,
        revision: String,
        longest: Duration,
        why: &str,
    ) -> bool {
        self.with(|rows| {
            let before = rows.remove(&row).filter(|row| row.revision == revision);
            let looks = before.as_ref().map_or(1, |row| row.looks.saturating_add(1));
            let is_news = before.is_none_or(|row| row.said.as_deref() != Some(why));
            let rest = looks.checked_sub(LOOKS_WITHOUT_REST).map(|doublings| {
                let factor = 2_u32.saturating_pow(doublings);
                FIRST_REST.saturating_mul(factor).min(longest)
            });
            let visits = Visits {
                revision,
                looks,
                until: Some(Instant::now() + rest.unwrap_or_default()),
                said: Some(why.to_owned()),
            };
            rows.insert(row, visits);
            is_news
        })
    }

    pub(super) fn forget(&self, row: &DvRow) {
        self.with(|rows| rows.remove(row));
    }

    /// Every rest is over.
    #[cfg(test)]
    pub(super) fn a_day_passes(&self) {
        self.with(|rows| {
            for visits in rows.values_mut() {
                visits.until = visits.until.map(|_| Instant::now());
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_that_gets_nowhere_rests_ever_longer_up_to_its_limit() {
        let visits = DvVisits::default();
        let row = || DvRow::Conversion(1);
        let rest = || {
            visits.with(|rows| {
                let until = rows[&row()].until.expect("not for good");
                until
                    .saturating_duration_since(Instant::now())
                    .as_secs_f64()
                    / 60.0
            })
        };
        for minutes in [0.0, 0.0, 2.0, 4.0, 8.0, 16.0, 32.0, 60.0, 60.0] {
            visits.got_nowhere(row(), "a".into(), CONVERSION_REST, "no");
            assert!((rest() - minutes).abs() < 0.1, "{} {minutes}", rest());
        }
        assert!(visits.rests(&row(), "a"));
        assert!(!visits.rests(&row(), "b"), "a changed row is due");
        visits.got_nowhere(row(), "b".into(), CONVERSION_REST, "no");
        assert!(!visits.rests(&row(), "b"), "and starts afresh");
    }

    #[test]
    fn the_same_reason_is_news_once_and_what_is_done_stays_done() {
        let visits = DvVisits::default();
        let row = || DvRow::Committed(1);
        let look = |why| visits.got_nowhere(row(), "a".into(), LEFTOVER_REST, why);
        assert!(look("read-only"));
        assert!(!look("read-only"));
        assert!(look("not empty"));
        visits.is_done(row(), "a".into());
        visits.a_day_passes();
        assert!(visits.rests(&row(), "a"));
        assert!(!visits.rests(&row(), "b"));
    }
}
