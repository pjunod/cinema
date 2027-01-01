use super::*;
#[cfg(feature = "hiqlite-store")]
use crate::cluster::clock::ClockRefusal;

/// A starting node's own guard never waits or refuses: missing coverage is
/// reported and the activation admission still proceeds.
#[cfg(feature = "hiqlite-store")]
#[test]
fn startup_clock_evidence_is_advisory_and_never_blocks_activation() {
    use crate::cluster::clock::{ClockDecision, ClusterClockGuard};
    let standalone = ClusterClockGuard::new(false);
    assert_eq!(startup_clock_advisory(&standalone, "observation"), None);

    // A replicated guard with an unreachable member has no coverage.
    let guard = std::sync::Arc::new(ClusterClockGuard::new(true));
    assert_eq!(
        startup_clock_advisory(&guard, "observation"),
        Some(ClockRefusal::Unknown)
    );
    let admission = guard
        .acquire_owned_for(ClockDecision::MembershipChange)
        .expect("startup activation is not refused for clock evidence");
    assert_eq!(admission.revalidate(), Ok(()));
    assert!(guard.prometheus().contains(
        "plurx_cluster_clock_advisory_refusals_total{decision=\"membership_change\",cause=\"unknown\"} 2\n"
    ));
}

#[tokio::test(start_paused = true)]
async fn immediate_watermark_errors_cannot_starve_due_startup_log() {
    let mut next_wait_log = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut due_logs = 0;
    for _ in 0..100 {
        due_logs += usize::from(startup_wait_log_is_due(&mut next_wait_log));
        tokio::time::advance(Duration::from_millis(100)).await;
    }
    due_logs += usize::from(startup_wait_log_is_due(&mut next_wait_log));

    assert_eq!(
        due_logs, 1,
        "the due ten-second log must survive fast errors"
    );
    assert!(!startup_wait_log_is_due(&mut next_wait_log));
}

/// The leader's real answer to a promotion its clock guard does not admit.
#[cfg(feature = "hiqlite-store")]
fn leader_clock_answer(guard_enforced: bool) -> Result<(), hiqlite::Error> {
    use hiqlite::membership_admission::{MembershipAcquisition, MembershipAdmission};
    // No membership watch and no samples: a leader that has not measured.
    let leader = super::super::membership::StartupMembershipAdmission::default();
    leader.clock_guard().set_enforced(guard_enforced);
    let answer = leader
        .prepare(MembershipAcquisition::Promote { node_id: 4 })
        .redeem();
    answer
}

/// 2026-12-28: a new voter exited on the leader's first refusal, so an
/// enforcing leader never got to measure it and no voter could join.
#[cfg(feature = "hiqlite-store")]
#[tokio::test(start_paused = true)]
async fn a_joining_voter_waits_while_the_leader_has_not_measured_its_clock() {
    let deadline = tokio::time::Instant::now() + MEMBERSHIP_ADMISSION_TIMEOUT;
    let measured = tokio::time::Instant::now() + Duration::from_secs(12);
    let mut asked = 0;
    promote_once_clock_is_measured(deadline, || {
        asked += 1;
        async move { leader_clock_answer(tokio::time::Instant::now() < measured) }
    })
    .await
    .expect("promoted once the leader can admit it");
    assert_eq!(asked, 13, "one request a second until the leader measured");
}

#[cfg(feature = "hiqlite-store")]
#[tokio::test(start_paused = true)]
async fn a_joining_voter_the_leader_never_bounds_is_refused_with_the_cause() {
    for cause in [ClockRefusal::Unknown, ClockRefusal::Offset] {
        let started = tokio::time::Instant::now();
        let deadline = started + MEMBERSHIP_ADMISSION_TIMEOUT;
        let error = promote_once_clock_is_measured(deadline, || async move {
            Err(super::super::membership::clock_refusal_error(cause))
        })
        .await
        .expect_err("no vote without a bounded measurement")
        .to_string();
        assert!(error.contains("cluster_clock_unbounded"), "{error}");
        assert!(error.contains(&cause.to_string()), "{error}");
        assert!(error.contains("time is synchronized"), "{error}");
        // The last request leaves an admitted vote time to take effect.
        let waited = started.elapsed();
        let last = MEMBERSHIP_ADMISSION_TIMEOUT - CLOCK_PROMOTION_RESERVE;
        assert!(waited < last, "{waited:?}");
        assert!(waited >= last - Duration::from_secs(2), "{waited:?}");
    }
}

/// Only the refusal made before a proposal may be asked again. Anything else
/// may already be a submitted membership change.
#[cfg(feature = "hiqlite-store")]
#[tokio::test(start_paused = true)]
async fn a_promotion_whose_outcome_is_unknown_is_never_submitted_again() {
    let deadline = tokio::time::Instant::now() + MEMBERSHIP_ADMISSION_TIMEOUT;
    for ambiguous in [
        "startup promotion outcome is unknown after deadline",
        "startup promotion response is unknown after deadline",
        "relayed: cluster_clock_unbounded: clock coverage is incomplete or expired",
    ] {
        let mut asked = 0;
        promote_once_clock_is_measured(deadline, || {
            asked += 1;
            async move { Err(hiqlite::Error::Error(ambiguous.into())) }
        })
        .await
        .expect_err("an unknown outcome ends this start");
        assert_eq!(asked, 1, "{ambiguous}");
    }
    let mut asked = 0;
    promote_once_clock_is_measured(deadline, || {
        asked += 1;
        async { Err(hiqlite::Error::Request("connection reset".into())) }
    })
    .await
    .expect_err("a lost connection ends this start");
    assert_eq!(asked, 1);
}

/// The promotion changes the voter set, so an enforcing coordinator refuses
/// the finalization that follows it until it has measured the new set.
#[cfg(feature = "hiqlite-store")]
#[tokio::test(start_paused = true)]
async fn join_finalization_waits_only_for_the_coordinators_clock_and_only_so_long() {
    let refused = || {
        let cause =
            crate::cluster::membership::MembershipError::ClockUnbounded(ClockRefusal::Unknown);
        StoreError::Migration(format!("{}: {cause} (HTTP 503)", cause.code()))
    };
    let mut asked = 0;
    finalize_once_clock_is_measured(|| {
        asked += 1;
        let answer = if asked < 11 { Err(refused()) } else { Ok(()) };
        async move { answer }
    })
    .await
    .expect("finalized once the voter set is measured");
    assert_eq!(asked, 11);

    let started = tokio::time::Instant::now();
    finalize_once_clock_is_measured(|| async { Err(refused()) })
        .await
        .expect_err("a coordinator that never measures leaves the token pending");
    assert!(started.elapsed() < CLOCK_JOIN_FINALIZE_WAIT);

    let mut asked = 0;
    finalize_once_clock_is_measured(|| {
        asked += 1;
        async {
            Err(StoreError::Migration(
                "join_request_ambiguous: no answer".into(),
            ))
        }
    })
    .await
    .expect_err("any other failure waits for the next start");
    assert_eq!(asked, 1);
}
