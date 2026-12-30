//! The provisional head: the first captions of a new audio operation, read
//! from the recognizer pass its preparation already makes at the playhead.
//!
//! They fill the wait for the first real range and nothing more. They are
//! never coverage, never a segment and never part of a saved track, and any
//! published range that overlaps one replaces it. They live in this node's
//! memory because the node that prepares an operation is the only one that
//! may serve its asset until the complete source digest is recorded; a
//! restart or another node simply waits for the range.
use plurx_core::store::subtitle_translation::TranslationCue;
use std::{
    collections::VecDeque,
    sync::{Mutex, MutexGuard, PoisonError},
};

const HEADS: usize = 32;

#[derive(Default)]
pub struct Heads {
    held: Mutex<VecDeque<(String, Vec<TranslationCue>)>>,
}

impl Heads {
    fn held(&self) -> MutexGuard<'_, VecDeque<(String, Vec<TranslationCue>)>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Replace the operation's head. An empty one only forgets the last.
    pub fn set(&self, operation_id: &str, cues: Vec<TranslationCue>) {
        let mut held = self.held();
        held.retain(|(id, _)| id != operation_id);
        if cues.is_empty() {
            return;
        }
        if held.len() >= HEADS {
            held.pop_front();
        }
        held.push_back((operation_id.to_owned(), cues));
    }

    pub(crate) fn contains(&self, operation_id: &str) -> bool {
        self.held().iter().any(|(id, _)| id == operation_id)
    }

    /// The operation's head cues inside the window that no published range
    /// (`covered`, half-open) overlaps.
    pub fn uncovered(
        &self,
        operation_id: &str,
        covered: &[(i64, i64)],
        from: i64,
        to: i64,
    ) -> Vec<TranslationCue> {
        self.held()
            .iter()
            .find(|(id, _)| id == operation_id)
            .map(|(_, cues)| {
                cues.iter()
                    .filter(|cue| cue.start_ms < to && cue.end_ms > from)
                    .filter(|cue| {
                        covered
                            .iter()
                            .all(|(start, end)| cue.end_ms <= *start || cue.start_ms >= *end)
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(start_ms: i64, end_ms: i64) -> TranslationCue {
        TranslationCue {
            cue_id: "a".repeat(64),
            start_ms,
            end_ms,
            text: format!("{start_ms}"),
        }
    }

    #[test]
    fn a_published_range_replaces_the_head_it_overlaps() {
        let heads = Heads::default();
        heads.set(
            "op",
            vec![
                cue(25_000, 28_000),
                cue(28_000, 31_000),
                cue(31_000, 33_000),
            ],
        );
        let starts = |covered: &[(i64, i64)], from, to| {
            heads
                .uncovered("op", covered, from, to)
                .iter()
                .map(|cue| cue.start_ms)
                .collect::<Vec<_>>()
        };
        assert_eq!(starts(&[], 0, 60_000), [25_000, 28_000, 31_000]);
        assert_eq!(starts(&[], 0, 28_000), [25_000]);
        assert_eq!(starts(&[(0, 30_000)], 0, 60_000), [31_000]);
        assert!(starts(&[(0, 30_000), (30_000, 60_000)], 0, 60_000).is_empty());
        assert!(heads.uncovered("other", &[], 0, 60_000).is_empty());
        heads.set("op", Vec::new());
        assert!(
            starts(&[], 0, 60_000).is_empty(),
            "a new preparation starts clean"
        );
    }

    #[test]
    fn heads_stay_bounded() {
        let heads = Heads::default();
        for index in 0..=HEADS {
            heads.set(&index.to_string(), vec![cue(0, 1_000)]);
        }
        assert_eq!(heads.held().len(), HEADS);
        assert!(heads.uncovered("0", &[], 0, 1_000).is_empty());
    }
}
