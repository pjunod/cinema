use super::{hand_back, hand_back_code, JobSettlement, QualifyEnd, CONTINUATION};

const ENDS: [QualifyEnd; 7] = [
    QualifyEnd::Stored,
    QualifyEnd::NotDue,
    QualifyEnd::NotMeasurable,
    QualifyEnd::Busy,
    QualifyEnd::OverBudget,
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
    // The scheduler's own reason, or the general interruption.
    assert_eq!(
        code(QualifyEnd::Interrupted, false),
        "title_playback_released"
    );
    assert_eq!(
        hand_back_code(QualifyEnd::Interrupted, false, "title_interrupted"),
        "title_interrupted"
    );
    // Each of these may leave its request pending: it is stored before the
    // slot is asked for. That does not change what happened, and Activity
    // must not read a slot that was taken twice as a node that refused.
    for owed in [false, true] {
        assert_eq!(code(QualifyEnd::Busy, owed), "fel_measurement_busy");
        // Not busy: no wait makes room, so Activity must show it.
        assert_eq!(
            code(QualifyEnd::OverBudget, owed),
            "fel_measurement_over_budget"
        );
        assert_eq!(
            code(QualifyEnd::Interrupted, owed),
            "title_playback_released"
        );
        assert_eq!(code(QualifyEnd::Failed, owed), "fel_qualification_failed");
        assert_eq!(
            code(QualifyEnd::NotMeasurable, owed),
            "fel_qualification_unavailable"
        );
    }
    // Another recipe pending beside a stored verdict is what the job waits
    // for. Both a borrowed job and a viewer's turn read what is pending
    // before they hand back.
    for end in [QualifyEnd::Stored, QualifyEnd::NotDue] {
        assert_eq!(code(end, true), "fel_recipe_pending", "{end:?}");
    }
}

/// A settled or interrupted turn is offered again after a second. A turn
/// whose measurement is owed, failed or cannot be made waits five, so one
/// that cannot finish does not come back every second.
#[test]
fn a_hand_back_that_cannot_finish_waits_longer() {
    for end in ENDS {
        for owed in [false, true] {
            let JobSettlement::Yield {
                error_code,
                not_before_ms,
                checkpoint: None,
            } = hand_back(end, owed, "title_interrupted", None, 100)
            else {
                panic!("a hand-back is an uncharged yield");
            };
            let code = error_code.expect("code");
            assert_eq!(code, hand_back_code(end, owed, "title_interrupted"));
            let soon = code == CONTINUATION || (code == "title_interrupted" && !owed);
            assert_eq!(
                not_before_ms,
                if soon { 1_100 } else { 5_100 },
                "{end:?}, owed {owed}"
            );
        }
    }
}
