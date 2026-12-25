use super::{hand_back_code, QualifyEnd, CONTINUATION};

const ENDS: [QualifyEnd; 5] = [
    QualifyEnd::Stored,
    QualifyEnd::NotDue,
    QualifyEnd::Busy,
    QualifyEnd::Interrupted,
    QualifyEnd::Failed,
];

/// The continuation code is the hand-back of a turn that stored its verdict
/// or found nothing due, with no measurement left owed here. Activity treats
/// that code as benign, so no other end may carry it.
#[test]
fn only_a_settled_qualification_hands_back_as_a_continuation() {
    for end in ENDS {
        for owed in [false, true] {
            let code = hand_back_code(end, owed, "title_interrupted");
            let settled = matches!(end, QualifyEnd::Stored | QualifyEnd::NotDue) && !owed;
            assert_eq!(code == CONTINUATION, settled, "{end:?}, owed {owed}");
        }
    }
}

#[test]
fn every_other_end_says_what_happened() {
    let code = |end, owed| hand_back_code(end, owed, "title_playback_released");
    assert_eq!(
        code(QualifyEnd::Stored, false),
        "title_qualification_continuation"
    );
    assert_eq!(
        code(QualifyEnd::NotDue, false),
        "title_qualification_continuation"
    );
    // The request is registered before the slot is asked for.
    assert_eq!(code(QualifyEnd::Busy, false), "fel_recipe_pending");
    // The scheduler's own reason, or the general interruption.
    assert_eq!(
        code(QualifyEnd::Interrupted, false),
        "title_playback_released"
    );
    assert_eq!(
        hand_back_code(QualifyEnd::Interrupted, false, "title_interrupted"),
        "title_interrupted"
    );
    // An error before anything was registered leaves nothing pending.
    assert_eq!(code(QualifyEnd::Failed, false), "fel_qualification_failed");
    // A measurement still owed here is what the job waits for, whatever
    // ended this turn (an error or preemption after the request was stored,
    // or another recipe pending beside a stored verdict).
    for end in ENDS {
        assert_eq!(code(end, true), "fel_recipe_pending", "{end:?}");
    }
}
