//! What a fragment-index delivery does when no holder could supply its copy.

use plurx_core::store::background_jobs::{EnqueueOutcome, JobState, FRAGMENT_REPAIR_WINDOW_MS};
use plurx_core::store::FRAGMENT_DELIVERY_HOLD_MS;

/// While a repair is queued or running.
const REPAIR_POLL_MS: i64 = 30_000;
/// While no repair can be asked for: a holder may still come back.
const HOLDER_POLL_MS: i64 = 5 * 60_000;

/// While this node itself cannot take a copy. A busy moment clears within the
/// first short waits; a full disk soon reaches the longest one, which keeps
/// repeated downloads of the same copy few.
const OWN_FAILURE_FIRST_POLL_MS: i64 = 5_000;
pub(super) const OWN_FAILURE_POLL_MS: i64 = 15 * 60_000;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum AfterRepair {
    /// Something can still supply the copy, so no attempt is spent.
    Wait { until_ms: i64 },
    /// The repair cannot supply this copy.
    Charge { code: &'static str },
}

/// `prior` is the state of the repair an `Existing` outcome names.
///
/// One repair is admitted per artifact and clock hour. Once it has settled,
/// every later request that hour is answered with it, and a copy lost again
/// has to wait for the next hour. Spending attempts on that wait ended the
/// delivery for good within minutes. `queued_ms` is when the delivery was
/// asked for: past the time its copy is held, a missing one is charged again,
/// so a holder this node can never reach does not keep it waiting for ever.
pub(super) fn after_repair(
    outcome: &EnqueueOutcome,
    prior: Option<JobState>,
    queued_ms: i64,
    now_ms: i64,
) -> AfterRepair {
    let try_again_in = |ms: i64| AfterRepair::Wait {
        until_ms: now_ms.saturating_add(ms),
    };
    match outcome {
        EnqueueOutcome::Accepted { .. }
        | EnqueueOutcome::QueueFull
        | EnqueueOutcome::JobCancelling { .. } => try_again_in(REPAIR_POLL_MS),
        EnqueueOutcome::Existing { .. } => match prior {
            Some(JobState::Queued | JobState::Running | JobState::Cancelling) => {
                try_again_in(REPAIR_POLL_MS)
            }
            Some(JobState::Failed) => AfterRepair::Charge {
                code: "artifact_repair_failed",
            },
            _ if now_ms.saturating_sub(queued_ms) >= FRAGMENT_DELIVERY_HOLD_MS => {
                AfterRepair::Charge {
                    code: "artifact_unavailable",
                }
            }
            Some(JobState::Succeeded | JobState::Cancelled) | None => {
                let next_window = FRAGMENT_REPAIR_WINDOW_MS - now_ms % FRAGMENT_REPAIR_WINDOW_MS;
                try_again_in(next_window.min(HOLDER_POLL_MS))
            }
        },
        EnqueueOutcome::Conflict => AfterRepair::Charge {
            code: "artifact_superseded",
        },
        EnqueueOutcome::DomainTerminal => AfterRepair::Charge {
            code: "artifact_repair_failed",
        },
        _ => AfterRepair::Charge {
            code: "artifact_unavailable",
        },
    }
}

/// This node could not take a copy that may well exist. Five charged attempts
/// pass in under two minutes, less than a full disk takes to clear. `claims`
/// counts every run of this delivery, those that waited for a repair too, so
/// the wait doubles with each run and is long at once after a long repair.
pub(super) fn after_own_failure(claims: i64, queued_ms: i64, now_ms: i64) -> AfterRepair {
    if now_ms.saturating_sub(queued_ms) >= FRAGMENT_DELIVERY_HOLD_MS {
        return AfterRepair::Charge {
            code: "artifact_delivery_failed",
        };
    }
    let doublings = claims.saturating_sub(1).clamp(0, 8);
    let wait_ms = (OWN_FAILURE_FIRST_POLL_MS << doublings).min(OWN_FAILURE_POLL_MS);
    AfterRepair::Wait {
        until_ms: now_ms.saturating_add(wait_ms),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn existing() -> EnqueueOutcome {
        EnqueueOutcome::Existing {
            job_id: "repair".into(),
            receipt_expires_ms: 1,
            cancelled: false,
        }
    }

    #[test]
    fn a_repair_already_settled_this_hour_does_not_spend_delivery_attempts() {
        let hour = 10 * FRAGMENT_REPAIR_WINDOW_MS;
        for prior in [Some(JobState::Succeeded), Some(JobState::Cancelled), None] {
            assert_eq!(
                after_repair(&existing(), prior, hour, hour + 1_000),
                AfterRepair::Wait {
                    until_ms: hour + 1_000 + HOLDER_POLL_MS
                }
            );
        }
        // Never past the moment a new repair can be asked for.
        assert_eq!(
            after_repair(
                &existing(),
                Some(JobState::Succeeded),
                hour,
                hour + FRAGMENT_REPAIR_WINDOW_MS - 1_000
            ),
            AfterRepair::Wait {
                until_ms: hour + FRAGMENT_REPAIR_WINDOW_MS
            }
        );
        assert_eq!(
            after_repair(&existing(), Some(JobState::Running), 0, hour),
            AfterRepair::Wait {
                until_ms: hour + REPAIR_POLL_MS
            }
        );
    }

    #[test]
    fn a_copy_no_repair_can_supply_is_charged_with_its_reason() {
        for (outcome, prior, code) in [
            (existing(), Some(JobState::Failed), "artifact_repair_failed"),
            (
                EnqueueOutcome::DomainTerminal,
                None,
                "artifact_repair_failed",
            ),
            (EnqueueOutcome::Conflict, None, "artifact_superseded"),
            (EnqueueOutcome::SourceChanged, None, "artifact_unavailable"),
        ] {
            assert_eq!(
                after_repair(&outcome, prior, 1, 1),
                AfterRepair::Charge { code }
            );
        }
    }

    #[test]
    fn a_delivery_does_not_wait_for_an_unreachable_holder_for_ever() {
        let asked = 1_000;
        assert!(matches!(
            after_repair(
                &existing(),
                Some(JobState::Succeeded),
                asked,
                asked + FRAGMENT_DELIVERY_HOLD_MS - 1
            ),
            AfterRepair::Wait { .. }
        ));
        assert_eq!(
            after_repair(
                &existing(),
                Some(JobState::Succeeded),
                asked,
                asked + FRAGMENT_DELIVERY_HOLD_MS
            ),
            AfterRepair::Charge {
                code: "artifact_unavailable"
            }
        );
    }

    #[test]
    fn a_receiver_that_cannot_store_a_copy_waits_but_not_for_ever() {
        for (claims, wait_ms) in [
            (0, 5_000),
            (1, 5_000),
            (2, 10_000),
            (8, 640_000),
            (9, OWN_FAILURE_POLL_MS),
            (i64::MAX, OWN_FAILURE_POLL_MS),
        ] {
            assert_eq!(
                after_own_failure(claims, 1_000, 2_000),
                AfterRepair::Wait {
                    until_ms: 2_000 + wait_ms
                },
                "claim {claims}"
            );
        }
        assert_eq!(
            after_own_failure(1, 1_000, 1_000 + FRAGMENT_DELIVERY_HOLD_MS),
            AfterRepair::Charge {
                code: "artifact_delivery_failed"
            }
        );
    }
}
