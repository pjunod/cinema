//! Node-local clock evidence and typed consumer admission. No HTTP or Store calls.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const CLOCK_OFFSET_REFUSAL_MS: i64 = crate::cluster::timing::clock::CLOCK_OFFSET_REFUSAL_MS;
pub const CLOCK_OBSERVATION_MAX_AGE: Duration =
    crate::cluster::timing::clock::CLOCK_OBSERVATION_MAX_AGE;
pub const CLOCK_LOCAL_DISCONTINUITY_TOLERANCE_MS: i64 =
    crate::cluster::timing::clock::CLOCK_LOCAL_DISCONTINUITY_TOLERANCE_MS;
#[cfg(feature = "hiqlite-store")]
const REMOVAL_REACHABILITY_STABILIZATION: Duration =
    crate::cluster::timing::clock::REMOVAL_REACHABILITY_STABILIZATION;

/// Address-free identity of a locally applied Raft membership entry. Log
/// identity is part of coverage even when an ABA change restores the same IDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClockMembershipIdentity {
    pub local_node: u64,
    pub log: (u64, u64, u64),
    pub members: BTreeSet<u64>,
    pub voters: BTreeSet<u64>,
}

/// A synchronous in-process watch only: implementations must not perform
/// network/Store IO or await. Unknown, stopped and unapplied return None.
pub trait ClockMembershipSource: Send + Sync {
    fn current(&self) -> Option<ClockMembershipIdentity>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeerClockOffset {
    Bounded {
        offset_us: i64,
        uncertainty_us: i64,
        observed_at: Instant,
    },
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The operator-enabled guard. `ClusterClockGuard::new` defaults to
    /// advisory mode, covered by `enforcement_off_admits_and_counts_advisory`.
    fn enforced() -> ClusterClockGuard {
        let guard = ClusterClockGuard::new(true);
        guard.set_enforced(true);
        guard
    }

    /// An instantaneous wall reading.
    fn read_at(at: Instant, wall_ms: Option<i64>) -> WallReading {
        WallReading {
            before: at,
            wall_ms,
            after: at,
        }
    }

    /// Make the next check see the wall `ms` ahead of where it left off.
    fn step_wall(guard: &ClusterClockGuard, ms: i64) {
        let mut inner = guard.inner.lock().expect("clock state lock");
        inner.anchor.as_mut().expect("fixture anchor").wall_ms -= ms;
    }

    /// Reads the real wall, pausing before the first `stalls` reads for longer
    /// than the discontinuity tolerance.
    fn stalled_wall(mut stalls: usize) -> impl FnMut() -> Option<i64> {
        move || {
            if stalls > 0 {
                stalls -= 1;
                std::thread::sleep(Duration::from_millis(
                    CLOCK_LOCAL_DISCONTINUITY_TOLERANCE_MS as u64 + 50,
                ));
            }
            wall_ms()
        }
    }

    #[test]
    fn stall_while_anchoring_is_not_a_discontinuity() {
        let guard = ClusterClockGuard::with_wall(false, stalled_wall(1));
        assert_eq!(guard.ticket().clock_generation, 0);
        // The anchor is the later, settled reading, so a step still shows.
        for (generation, step_ms) in [(1, 1_000), (2, -1_000)] {
            step_wall(&guard, step_ms);
            assert_eq!(guard.ticket().clock_generation, generation, "{step_ms}");
        }
    }

    #[test]
    fn stall_while_reanchoring_is_one_discontinuity() {
        let guard = ClusterClockGuard::new(false);
        step_wall(&guard, 15_000);
        {
            let mut inner = guard.inner.lock().expect("clock state lock");
            ClusterClockGuard::continuity(&mut inner, WallReading::take(stalled_wall(1)));
        }
        assert_eq!(guard.ticket().clock_generation, 1);
    }

    #[test]
    fn unsettled_reading_never_becomes_the_anchor() {
        let guard = ClusterClockGuard::with_wall(false, stalled_wall(usize::MAX));
        assert!(guard.inner.lock().expect("clock lock").anchor.is_none());
        // Nothing to compare with, so the next check refuses and re-anchors.
        assert_eq!(guard.ticket().clock_generation, 1);
        assert_eq!(guard.ticket().clock_generation, 1);
    }

    #[test]
    fn continuity_allows_both_brackets_and_nothing_more() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        // Anchored somewhere in 0..=20 ms, read somewhere in 1000..=1400 ms:
        // the clock ran for 980 to 1400 ms.
        let anchor = WallAnchor {
            before: at(0),
            wall_ms: 50_000,
            after: at(20),
        };
        for (advanced, continues) in [
            (980 - 251, false),
            (980 - 250, true),
            (1_400 + 250, true),
            (1_400 + 251, false),
        ] {
            let reading = WallReading {
                before: at(1_000),
                wall_ms: Some(50_000 + advanced),
                after: at(1_400),
            };
            assert_eq!(anchor.continues_to(&reading), continues, "{advanced}");
        }
    }

    fn bounded(now: Instant) -> BTreeMap<String, PeerClockOffset> {
        BTreeMap::from([(
            "peer".into(),
            PeerClockOffset::Bounded {
                offset_us: 0,
                uncertainty_us: 1000,
                observed_at: now,
            },
        )])
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn continuous_capture_does_not_soften_unknown_when_clock_enforcement_is_off() {
        let guard = Arc::new(ClusterClockGuard::new(true));
        assert!(!guard.is_enforced());
        // Capture is local evidence only; the unproved roster is refused
        // where a deadline would cross nodes, with enforcement off.
        let original = guard
            .capture_continuous()
            .expect("healthy local BOOTTIME on an unproved cluster");
        assert!(matches!(
            original.grant_deadline_after(Duration::from_secs(1)),
            Err(ClockRefusal::Unknown)
        ));
        let local = original
            .deadline_after(Duration::from_secs(1))
            .expect("local mint needs no cluster evidence");
        assert_eq!(local.mint(), ContinuousMint::Local);
        assert!(matches!(
            local.grant_remaining(),
            Err(ClockRefusal::Unknown)
        ));
        local
            .entry_remaining()
            .expect("local entry needs no cluster evidence");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn continuous_deadline_replay_requires_original_capture_not_equal_public_stamps() {
        let guard = Arc::new(ClusterClockGuard::new(false));
        let first = guard
            .capture_continuous()
            .expect("actual healthy standalone clock");
        let second = guard
            .capture_continuous()
            .expect("independent actual clock capture");
        let first = first
            .deadline_after(Duration::from_secs(1))
            .expect("live original cutoff");
        let mut second = second
            .deadline_after(Duration::from_secs(1))
            .expect("live independent cutoff");
        // Pure identity comparison only, AFTER actual strict construction.
        // No edited value is read by remaining(), scheduling or native work.
        second.capture.captured_ns = first.capture.captured_ns;
        second.capture.monotonic_before = first.capture.monotonic_before;
        second.capture.decision = first.capture.decision;
        second.capture.admission_generation = first.capture.admission_generation;
        second.cutoff_ns = first.cutoff_ns;
        assert!(first.same_original(&first.clone()));
        assert!(!first.same_original(&second));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn continuous_deadline_queries_keep_original_cutoff_and_reject_discontinuity() {
        let guard = Arc::new(ClusterClockGuard::new(false));
        let original = guard
            .capture_continuous()
            .expect("actual healthy standalone clock");
        assert!(matches!(
            original.deadline_after(Duration::ZERO),
            Err(ClockRefusal::Unknown)
        ));
        let deadline = original
            .deadline_after(Duration::from_secs(1))
            .expect("live original cutoff");
        let cutoff = deadline.cutoff_ns;
        let before = deadline
            .entry_remaining()
            .expect("first actual BOOTTIME read");
        let after = deadline
            .entry_remaining()
            .expect("second actual BOOTTIME read");
        assert!(after <= before);
        assert_eq!(deadline.cutoff_ns, cutoff);
        assert_eq!(
            deadline
                .monotonic_cutoff()
                .expect("original scheduling instant"),
            original.monotonic_before + Duration::from_secs(1)
        );
        // Existing real guard continuity mechanism sees a wall/monotonic
        // disagreement. Advisory mode must not redeem the original deadline.
        step_wall(&guard, 15_000);
        assert!(matches!(
            deadline.entry_remaining(),
            Err(ClockRefusal::LocalDiscontinuity)
        ));
    }

    #[cfg(target_os = "linux")]
    fn accepted_grant(guard: &Arc<ClusterClockGuard>) -> ContinuousDeadline {
        let accepted = guard
            .capture_continuous()
            .expect("healthy local BOOTTIME")
            .grant_deadline_after(Duration::from_secs(5))
            .expect("a bounded cluster admits the grant");
        assert_eq!(accepted.mint(), ContinuousMint::ClusterGrant);
        accepted
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn roster_hiccup_does_not_close_an_accepted_continuous_deadline() {
        // Advisory default: neither seam consults the operator switch.
        let guard = Arc::new(ClusterClockGuard::new(true));
        publish_offset(&guard, 0, 1_000);
        let accepted = accepted_grant(&guard);
        guard.roster_failed();
        accepted
            .entry_remaining()
            .expect("a roster read timeout leaves local evidence intact");
        assert!(matches!(
            accepted.grant_remaining(),
            Err(ClockRefusal::GenerationChanged)
        ));

        publish_offset(&guard, 0, 1_000);
        let accepted = accepted_grant(&guard);
        guard.inner.lock().expect("clock lock").snapshot.peers =
            bounded(Instant::now() - Duration::from_secs(26));
        accepted
            .entry_remaining()
            .expect("a missed probe leaves local evidence intact");
        assert!(matches!(
            accepted.grant_remaining(),
            Err(ClockRefusal::Unknown)
        ));

        publish_offset(&guard, 0, 1_000);
        let accepted = accepted_grant(&guard);
        publish_offset(&guard, 2_500_000, 1_000);
        accepted
            .entry_remaining()
            .expect("an offset past refusal is grant-time policy");
        assert!(matches!(
            accepted.grant_remaining(),
            Err(ClockRefusal::Offset)
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn real_boottime_expiry_still_closes_entry() {
        let guard = Arc::new(ClusterClockGuard::new(false));
        guard.hold_boottime_for_test();
        let deadline = guard
            .capture_continuous()
            .expect("healthy local BOOTTIME")
            .deadline_after(Duration::from_millis(50))
            .expect("live original cutoff");
        let scheduled = deadline.monotonic_cutoff().expect("scheduling instant");
        deadline
            .entry_remaining()
            .expect("the cutoff is live until the clock moves");
        std::thread::sleep(Duration::from_millis(100));
        // Release the hold: the guard reads the real BOOTTIME again, so what
        // closes the cutoff is time that really passed.
        guard.held_boottime_ns.store(0, Ordering::Relaxed);
        assert!(matches!(
            deadline.entry_remaining(),
            Err(ClockRefusal::Unknown)
        ));
        assert_eq!(deadline.monotonic_cutoff().expect("unchanged"), scheduled);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_discontinuity_closes_entry_without_cluster_evidence() {
        let guard = Arc::new(ClusterClockGuard::new(true));
        publish_offset(&guard, 0, 1_000);
        let accepted = accepted_grant(&guard);
        accepted.entry_remaining().expect("accepted and live");
        // The cluster evidence is still bounded; only the local clock moved.
        step_wall(&guard, 15_000);
        assert!(matches!(
            accepted.entry_remaining(),
            Err(ClockRefusal::LocalDiscontinuity)
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn continuous_refusals_split_grant_from_entry_seams() {
        let guard = Arc::new(ClusterClockGuard::new(true));
        let original = guard.capture_continuous().expect("healthy local BOOTTIME");
        assert!(original
            .grant_deadline_after(Duration::from_secs(1))
            .is_err());
        let line = |seam: &str, cause: &str, count: u64| {
            format!("plurx_cluster_clock_continuous_refusals_total{{seam=\"{seam}\",cause=\"{cause}\"}} {count}\n")
        };
        let metrics = guard.prometheus();
        assert!(metrics.contains(&line("grant", "unknown", 1)), "{metrics}");
        assert!(metrics.contains(&line("entry", "unknown", 0)), "{metrics}");
        // A local mint is not a seam; its later expiry is an entry refusal.
        guard.hold_boottime_for_test();
        let short = guard
            .capture_continuous()
            .expect("healthy local BOOTTIME")
            .deadline_after(Duration::from_millis(20))
            .expect("live local cutoff");
        guard.advance_held_boottime_for_test(Duration::from_millis(20));
        assert!(short.entry_remaining().is_err());
        let metrics = guard.prometheus();
        assert!(metrics.contains(&line("grant", "unknown", 1)), "{metrics}");
        assert!(metrics.contains(&line("entry", "unknown", 1)), "{metrics}");
    }

    #[test]
    fn local_discontinuity_invalidates_generation() {
        // Before the next probe, during t1/t4, after a decision ticket, and
        // a common-mode peer step all use the same serialized generation fence.
        for stage in [
            "before probe",
            "during exchange",
            "after ticket",
            "common mode",
        ] {
            let guard = enforced();
            let ticket = guard.roster(&["peer".into()]);
            assert!(guard.publish(ticket, bounded(Instant::now())));
            let old = guard.ticket();
            {
                let mut inner = guard.inner.lock().expect("clock state lock");
                let wall = inner.anchor.expect("fixture anchor").wall_ms + 15_000;
                ClusterClockGuard::continuity(&mut inner, read_at(Instant::now(), Some(wall)));
                assert_eq!(
                    inner.snapshot.clock_generation,
                    old.clock_generation + 1,
                    "{stage}"
                );
                assert!(matches!(
                    inner.snapshot.state,
                    ClusterClockState::Incomplete { .. }
                ));
                assert_eq!(inner.snapshot.peers["peer"], PeerClockOffset::Unknown);
            }
            assert!(!guard.publish(old, bounded(Instant::now())), "{stage}");
        }
    }

    #[test]
    fn fixed_anchor_and_unrepresentable_wall_invalidate() {
        let guard = enforced();
        let mut inner = guard.inner.lock().expect("clock state lock");
        let anchor = inner.anchor.expect("fixture anchor");
        let (mono, wall) = (anchor.after, anchor.wall_ms);
        for delta in [100, 200] {
            ClusterClockGuard::continuity(&mut inner, read_at(mono, Some(wall + delta)));
            assert_eq!(inner.snapshot.clock_generation, 0);
        }
        ClusterClockGuard::continuity(&mut inner, read_at(mono, Some(wall + 300)));
        assert_eq!(inner.snapshot.clock_generation, 1);
        ClusterClockGuard::continuity(&mut inner, read_at(mono, None));
        assert_eq!(inner.snapshot.clock_generation, 2);
    }

    #[test]
    fn roster_failure_expiry_and_passive_metrics_preserve_unknown() {
        let guard = enforced();
        assert!(matches!(
            guard.snapshot().state,
            ClusterClockState::Incomplete { .. }
        ));
        let ticket = guard.roster(&["peer".into()]);
        assert!(guard.publish(ticket, bounded(Instant::now())));
        assert!(guard
            .prometheus()
            .contains("plurx_cluster_clock_offset_seconds{peer=\"peer\"} 0\n"));
        let old = guard.ticket();
        guard.roster_failed();
        assert!(!guard.publish(old, bounded(Instant::now())));
        assert!(!guard
            .prometheus()
            .contains("plurx_cluster_clock_offset_seconds{peer=\"peer\"}"));
        let ticket = guard.roster(&["peer".into()]);
        assert!(guard.publish(ticket, bounded(Instant::now() - Duration::from_secs(26))));
        assert!(matches!(
            guard.snapshot().state,
            ClusterClockState::Incomplete { .. }
        ));
        let ticket = guard.roster(&[]);
        assert!(guard.publish(ticket, BTreeMap::new()));
        assert_eq!(guard.snapshot().state, ClusterClockState::NoPeers);
        assert!(!guard.prometheus().contains("peer=\"peer\""));
        assert_eq!(
            ClusterClockGuard::new(false).snapshot().state,
            ClusterClockState::NoPeers
        );
    }

    fn publish_offset(guard: &ClusterClockGuard, offset_us: i64, uncertainty_us: i64) {
        let ticket = guard.roster(&["peer".into()]);
        assert!(guard.publish(
            ticket,
            BTreeMap::from([(
                "peer".into(),
                PeerClockOffset::Bounded {
                    offset_us,
                    uncertainty_us,
                    observed_at: Instant::now(),
                },
            )])
        ));
    }

    #[test]
    fn prepared_admission_never_replaces_original_refusal_time_or_guard() {
        let guard = enforced();
        let initially_unknown = guard.acquire();
        assert!(guard.prometheus().contains(
            "plurx_cluster_clock_refusals_total{decision=\"membership_change\",cause=\"unknown\"} 0\n"
        ));
        publish_offset(&guard, 0, 1_000);
        assert_eq!(
            guard
                .admit_for(ClockDecision::MembershipChange, initially_unknown)
                .err(),
            Some(ClockRefusal::Unknown),
            "later recovery must not mint a new pre-await admission"
        );
        let prepared = guard.acquire().expect("bounded entry");
        let original_now = prepared.now_ms();
        let admitted = guard
            .admit_for(ClockDecision::MembershipChange, Ok(prepared))
            .expect("unchanged exact guard");
        assert_eq!(admitted.now_ms(), original_now);
        guard.roster_failed();
        publish_offset(&guard, 0, 1_000);
        assert_eq!(
            guard
                .admit_for(ClockDecision::MembershipChange, Ok(prepared))
                .err(),
            Some(ClockRefusal::GenerationChanged)
        );
        let other = ClusterClockGuard::new(false);
        other.set_enforced(true);
        assert_eq!(
            other
                .admit_for(ClockDecision::MembershipChange, guard.acquire())
                .err(),
            Some(ClockRefusal::GenerationChanged),
            "an equal-looking foreign guard is not authority"
        );
        publish_offset(&guard, 2_500_000, 1_000);
        let originally_unbounded = guard.acquire();
        publish_offset(&guard, 0, 1_000);
        assert_eq!(
            guard
                .admit_for(ClockDecision::MembershipChange, originally_unbounded)
                .err(),
            Some(ClockRefusal::Offset)
        );
        let before = guard.prometheus();
        let unused_idempotent_capture = guard.acquire();
        assert!(unused_idempotent_capture.is_ok());
        assert_eq!(
            guard.prometheus(),
            before,
            "discarded pure capture is not refusal"
        );
        assert!(before.contains(
            "plurx_cluster_clock_refusals_total{decision=\"membership_change\",cause=\"unknown\"} 1\n"
        ));
        assert!(before.contains(
            "plurx_cluster_clock_refusals_total{decision=\"membership_change\",cause=\"generation_changed\"} 1\n"
        ));
        assert!(before.contains(
            "plurx_cluster_clock_refusals_total{decision=\"membership_change\",cause=\"offset\"} 1\n"
        ));
    }

    #[test]
    fn consumer_refusals_count_only_typed_admission_not_policy_or_scrapes() {
        let guard = enforced();
        assert_eq!(guard.acquire().err(), Some(ClockRefusal::Unknown));
        assert_eq!(
            guard.acquire_for(ClockDecision::ExpiryScan).err(),
            Some(ClockRefusal::Unknown)
        );
        publish_offset(&guard, 0, 1_000);
        let acquired = guard
            .acquire_for(ClockDecision::Takeover)
            .expect("safe acquisition");
        let original_now = acquired.now_ms();
        guard.roster_failed();
        assert_eq!(
            guard.revalidate_for(ClockDecision::Takeover, &acquired),
            Err(ClockRefusal::GenerationChanged)
        );
        assert_eq!(acquired.now_ms(), original_now);
        let first = guard.prometheus();
        let second = guard.prometheus();
        assert_eq!(first, second, "scraping must not count another refusal");
        assert!(first.contains(
            "plurx_cluster_clock_refusals_total{decision=\"expiry_scan\",cause=\"unknown\"} 1\n"
        ));
        assert!(first.contains(
            "plurx_cluster_clock_refusals_total{decision=\"takeover\",cause=\"generation_changed\"} 1\n"
        ));
        assert!(first.contains(
            "plurx_cluster_clock_refusals_total{decision=\"takeover\",cause=\"unknown\"} 0\n"
        ));
        assert_eq!(
            first
                .lines()
                .filter(|line| line.starts_with("plurx_cluster_clock_refusals_total{"))
                .count(),
            12,
            "metric cardinality is exactly three decisions by four causes"
        );
    }

    #[test]
    fn owned_acquisition_keeps_original_guard_time_across_detached_preparation() {
        let guard = Arc::new(ClusterClockGuard::new(false));
        let proof = guard
            .acquire_owned_for(ClockDecision::Takeover)
            .expect("standalone admission");
        let original_now = proof.now_ms();
        drop(guard);
        let (carried_now, result) = std::thread::spawn(move || {
            std::thread::yield_now();
            (proof.now_ms(), proof.revalidate())
        })
        .join()
        .expect("opaque owned proof moves into detached work");
        assert_eq!(carried_now, original_now);
        assert_eq!(result, Ok(()));

        for cause in ["recovered generation", "local/common-mode step", "expiry"] {
            let guard = Arc::new(enforced());
            publish_offset(&guard, 0, 1_000);
            let proof = guard
                .acquire_owned_for(ClockDecision::Takeover)
                .expect("safe bound");
            let original_now = proof.now_ms();
            match cause {
                "recovered generation" => {
                    guard.roster_failed();
                    publish_offset(&guard, 0, 1_000);
                }
                "local/common-mode step" => {
                    let mut inner = guard.inner.lock().expect("clock state lock");
                    let wall = inner.anchor.expect("fixture anchor").wall_ms + 15_000;
                    ClusterClockGuard::continuity(&mut inner, read_at(Instant::now(), Some(wall)));
                }
                "expiry" => {
                    let mut inner = guard.inner.lock().expect("clock state lock");
                    inner.snapshot.peers = bounded(Instant::now() - Duration::from_secs(26));
                }
                _ => unreachable!(),
            }
            assert_eq!(
                proof.revalidate(),
                Err(match cause {
                    "local/common-mode step" => ClockRefusal::LocalDiscontinuity,
                    // Expiry is not an identity change: the current policy
                    // re-check refuses it as Unknown coverage.
                    "expiry" => ClockRefusal::Unknown,
                    _ => ClockRefusal::GenerationChanged,
                }),
                "{cause}"
            );
            assert_eq!(proof.now_ms(), original_now, "{cause}");
        }
    }

    #[test]
    fn acquisition_current_missing_peer_invalidates_atomically_but_stale_round_does_not() {
        let guard = enforced();
        publish_offset(&guard, 0, 1_000);
        let safe = guard.acquire().expect("safe prior evidence");
        let round = guard.roster(&["peer".into()]);
        assert!(!guard.publish(round, BTreeMap::new()));
        assert_eq!(
            guard.revalidate(&safe),
            Err(ClockRefusal::GenerationChanged)
        );
        assert_eq!(guard.acquire().err(), Some(ClockRefusal::Unknown));

        let stale = guard.roster(&["peer".into()]);
        publish_offset(&guard, 0, 1_000);
        let newer = guard.acquire().expect("newer safe evidence");
        assert!(!guard.publish(stale, BTreeMap::new()));
        assert_eq!(guard.revalidate(&newer), Ok(()));
        assert!(guard.acquire().is_ok());
    }

    #[test]
    fn acquisition_requires_exact_fresh_roster_and_safe_upper_bound() {
        let standalone = ClusterClockGuard::new(false);
        let ticket = standalone.acquire().expect("standalone proof");
        assert!(ticket.now_ms() > 0);
        assert_eq!(standalone.revalidate(&ticket), Ok(()));

        let guard = enforced();
        assert_eq!(guard.acquire().err(), Some(ClockRefusal::Unknown));
        guard.roster(&[]);
        let empty = guard.acquire().expect("proved empty committed roster");
        assert_eq!(guard.revalidate(&empty), Ok(()));
        {
            let mut inner = guard.inner.lock().expect("clock state lock");
            inner.roster_observed_at = Some(Instant::now() - Duration::from_secs(26));
        }
        assert_eq!(guard.acquire().err(), Some(ClockRefusal::Unknown));
        assert_eq!(guard.revalidate(&empty), Err(ClockRefusal::Unknown));

        // Exact threshold includes uncertainty, on either side of zero.
        for offset in [1_999_000, -1_999_000] {
            publish_offset(&guard, offset, 1_000);
            assert!(guard.acquire().is_ok());
        }
        for (offset, uncertainty) in [(1_500_000, 601_000), (-2_500_000, 1_000)] {
            publish_offset(&guard, offset, uncertainty);
            assert_eq!(guard.acquire().err(), Some(ClockRefusal::Offset));
        }
        for (offset, uncertainty) in [(i64::MIN, 1_000), (0, -1)] {
            publish_offset(&guard, offset, uncertainty);
            assert_eq!(guard.acquire().err(), Some(ClockRefusal::Unknown));
        }
        publish_offset(&guard, 0, 1_000);
        {
            let mut inner = guard.inner.lock().expect("clock state lock");
            inner.snapshot.peers = bounded(Instant::now() - Duration::from_secs(26));
        }
        assert_eq!(guard.acquire().err(), Some(ClockRefusal::Unknown));
        publish_offset(&guard, 0, 1_000);
        {
            let mut inner = guard.inner.lock().expect("clock state lock");
            inner.snapshot.peers = bounded(Instant::now() + Duration::from_secs(1));
        }
        assert_eq!(guard.acquire().err(), Some(ClockRefusal::Unknown));
        guard.roster_failed();
        assert_eq!(guard.acquire().err(), Some(ClockRefusal::Unknown));
    }

    #[test]
    fn acquisition_ticket_is_guard_bound_and_rechecks_both_generations() {
        let guard = enforced();
        publish_offset(&guard, 0, 1_000);
        let ticket = guard.acquire().expect("safe initial ticket");
        let original_now = ticket.now_ms();
        let other = enforced();
        publish_offset(&other, 0, 1_000);
        assert_eq!(
            other.revalidate(&ticket),
            Err(ClockRefusal::GenerationChanged)
        );
        assert_eq!(guard.revalidate(&ticket), Ok(()));
        assert_eq!(ticket.now_ms(), original_now);

        // An ordinary completed round (the prober's ~10 s cadence) is not
        // decision evidence: the same ticket stays valid while the policy
        // still admits, so a long startup/takeover tail is not refused.
        publish_offset(&guard, 0, 1_000);
        assert_eq!(guard.revalidate(&ticket), Ok(()));
        let ticket = guard.acquire().expect("new safe ticket");
        guard.roster(&["peer".into(), "new-peer".into()]);
        assert_eq!(
            guard.revalidate(&ticket),
            Err(ClockRefusal::GenerationChanged)
        );
        assert_eq!(guard.acquire().err(), Some(ClockRefusal::Unknown));

        publish_offset(&guard, 0, 1_000);
        let ticket = guard.acquire().expect("safe before failed round");
        let round = guard.roster(&["peer".into()]);
        assert!(guard.publish(
            round,
            BTreeMap::from([("peer".into(), PeerClockOffset::Unknown)])
        ));
        assert_eq!(guard.revalidate(&ticket), Err(ClockRefusal::Unknown));
        assert_eq!(guard.acquire().err(), Some(ClockRefusal::Unknown));
    }

    #[test]
    fn completed_rounds_keep_tickets_but_policy_is_rechecked() {
        let guard = Arc::new(enforced());
        publish_offset(&guard, 0, 1_000);
        let ticket = guard.acquire().expect("safe ticket");
        let owned = guard
            .acquire_owned_for(ClockDecision::Takeover)
            .expect("safe owned ticket");
        for _ in 0..5 {
            publish_offset(&guard, 250_000, 1_000);
        }
        assert_eq!(guard.revalidate(&ticket), Ok(()));
        assert_eq!(owned.revalidate(), Ok(()));
        publish_offset(&guard, 2_500_000, 1_000);
        assert_eq!(guard.revalidate(&ticket), Err(ClockRefusal::Offset));
        assert_eq!(owned.revalidate(), Err(ClockRefusal::Offset));
        publish_offset(&guard, 0, 1_000);
        assert_eq!(
            guard.revalidate(&ticket),
            Ok(()),
            "same identity, safe again"
        );
        guard.roster_failed();
        publish_offset(&guard, 0, 1_000);
        assert_eq!(
            guard.revalidate(&ticket),
            Err(ClockRefusal::GenerationChanged),
            "roster failure is decision evidence"
        );
    }

    #[test]
    fn enforcement_off_admits_and_counts_advisory() {
        let guard = Arc::new(ClusterClockGuard::new(true));
        assert!(!guard.is_enforced(), "default is advisory");
        assert_eq!(guard.check_evidence(), Err(ClockRefusal::Unknown));
        let pure = guard.acquire().expect("uncounted capture admits while off");
        assert_eq!(guard.revalidate(&pure), Ok(()));
        let takeover = guard
            .acquire_for(ClockDecision::Takeover)
            .expect("takeover is never blocked while off");
        let owned = guard
            .acquire_owned_for(ClockDecision::ExpiryScan)
            .expect("expiry is never blocked while off");
        let membership = guard
            .admit_for(ClockDecision::MembershipChange, Err(ClockRefusal::Unknown))
            .expect("an originally refused capture is admitted while off");
        assert!(membership.now_ms() > 0);
        guard.roster_failed();
        assert_eq!(
            guard.revalidate_for(ClockDecision::Takeover, &takeover),
            Ok(())
        );
        assert_eq!(owned.revalidate(), Ok(()));
        let metrics = guard.prometheus();
        assert!(metrics.contains("plurx_cluster_clock_enforced 0\n"));
        assert!(
            metrics
                .lines()
                .filter(|line| line.starts_with("plurx_cluster_clock_refusals_total{"))
                .all(|line| line.ends_with(" 0")),
            "nothing is actually refused while off"
        );
        for line in [
            "plurx_cluster_clock_advisory_refusals_total{decision=\"takeover\",cause=\"unknown\"} 1\n",
            "plurx_cluster_clock_advisory_refusals_total{decision=\"takeover\",cause=\"generation_changed\"} 1\n",
            "plurx_cluster_clock_advisory_refusals_total{decision=\"expiry_scan\",cause=\"unknown\"} 1\n",
            "plurx_cluster_clock_advisory_refusals_total{decision=\"expiry_scan\",cause=\"generation_changed\"} 1\n",
            "plurx_cluster_clock_advisory_refusals_total{decision=\"membership_change\",cause=\"unknown\"} 1\n",
        ] {
            assert!(metrics.contains(line), "{line}");
        }
        assert_eq!(
            metrics
                .lines()
                .filter(|line| line.starts_with("plurx_cluster_clock_advisory_refusals_total{"))
                .count(),
            12,
            "advisory vocabulary is the same closed three by four"
        );

        // Turning it on applies the current policy to tickets minted while off.
        guard.set_enforced(true);
        assert_eq!(
            guard.revalidate_for(ClockDecision::Takeover, &takeover),
            Err(ClockRefusal::GenerationChanged)
        );
        assert_eq!(
            guard.acquire_for(ClockDecision::Takeover).err(),
            Some(ClockRefusal::Unknown)
        );
        publish_offset(&guard, 0, 1_000);
        assert!(guard.acquire_for(ClockDecision::Takeover).is_ok());
        assert!(guard
            .prometheus()
            .contains("plurx_cluster_clock_enforced 1\n"));
    }

    #[test]
    fn acquisition_refuses_common_mode_step_and_unrepresentable_wall() {
        let guard = enforced();
        publish_offset(&guard, 0, 1_000);
        let ticket = guard.acquire().expect("safe before common-mode step");
        // Relative peer offsets still say zero. Only synchronous local
        // continuity at the actual policy read can invalidate this proof.
        step_wall(&guard, 15_000);
        assert_eq!(
            guard.revalidate(&ticket),
            Err(ClockRefusal::LocalDiscontinuity)
        );
        assert_eq!(guard.acquire().err(), Some(ClockRefusal::Unknown));
        assert!(!guard.snapshot().readiness.is_unbounded());
        publish_offset(&guard, 0, 1_000);
        {
            let mut inner = guard.inner.lock().expect("clock state lock");
            inner.anchor = None;
        }
        assert_eq!(
            guard.acquire().err(),
            Some(ClockRefusal::LocalDiscontinuity)
        );
        assert_eq!(guard.acquire().err(), Some(ClockRefusal::Unknown));
    }

    #[test]
    fn readiness_counts_completed_positive_rounds_and_resets_on_invalid_evidence() {
        let guard = enforced();
        assert!(!guard.snapshot().readiness.is_unbounded());
        publish_offset(&guard, 2_500_000, 1_000);
        for _ in 0..10 {
            assert!(
                !guard.snapshot().readiness.is_unbounded(),
                "polls are not rounds"
            );
        }
        let invalid = guard.roster(&["peer".into()]);
        assert!(!guard.publish(invalid, BTreeMap::new()));
        assert!(!guard.snapshot().readiness.is_unbounded());
        publish_offset(&guard, -2_500_000, 1_000);
        assert!(!guard.snapshot().readiness.is_unbounded());
        publish_offset(&guard, -2_500_000, 1_000);
        assert!(guard.snapshot().readiness.is_unbounded());
        for reset in [
            "safe",
            "unknown",
            "failure",
            "expiry",
            "roster",
            "continuity",
        ] {
            match reset {
                "safe" => publish_offset(&guard, 0, 1_000),
                "unknown" => {
                    let round = guard.roster(&["peer".into()]);
                    assert!(guard.publish(
                        round,
                        BTreeMap::from([("peer".into(), PeerClockOffset::Unknown)])
                    ));
                }
                "failure" => guard.roster_failed(),
                "expiry" => {
                    let mut inner = guard.inner.lock().expect("clock state lock");
                    inner.snapshot.peers = bounded(Instant::now() - Duration::from_secs(26));
                }
                "roster" => {
                    guard.roster(&[]);
                }
                "continuity" => {
                    let mut inner = guard.inner.lock().expect("clock state lock");
                    inner.anchor = None;
                    drop(inner);
                    assert_eq!(
                        guard.acquire().err(),
                        Some(ClockRefusal::LocalDiscontinuity)
                    );
                }
                _ => unreachable!("listed fixture reset"),
            }
            assert!(!guard.snapshot().readiness.is_unbounded(), "{reset}");
            publish_offset(&guard, 2_500_000, 1_000);
            assert!(
                !guard.snapshot().readiness.is_unbounded(),
                "first round after {reset}"
            );
            publish_offset(&guard, 2_500_000, 1_000);
            assert!(
                guard.snapshot().readiness.is_unbounded(),
                "second round after {reset}"
            );
        }
        let metrics = guard.prometheus();
        assert!(metrics.contains("measurement-only emits zero"));
        assert!(metrics.contains(
            "plurx_cluster_clock_refusals_total{decision=\"takeover\",cause=\"offset\"} 0"
        ));
    }

    #[test]
    #[cfg(feature = "hiqlite-store")]
    fn k06_removal_directory_pins_uuid_raft_origin_and_original_time() {
        struct Source(ClockMembershipIdentity);
        impl ClockMembershipSource for Source {
            fn current(&self) -> Option<ClockMembershipIdentity> {
                Some(self.0.clone())
            }
        }
        let identity = ClockMembershipIdentity {
            local_node: 1,
            log: (2, 1, 7),
            members: BTreeSet::from([1, 2, 3]),
            voters: BTreeSet::from([1, 2]),
        };
        let guard = ClusterClockGuard::with_membership_source(Arc::new(Source(identity.clone())));
        guard.set_enforced(true);
        let target = "00000000-0000-0000-0000-000000000002";
        let survivor = "00000000-0000-0000-0000-000000000003";
        let mut roster = super::super::membership::ClockPeerRoster {
            membership: Some(identity.clone()),
            peers: vec![
                super::super::membership::ActivityPeer {
                    node_id: target.into(),
                    raft_id: 2,
                    http_base: Some("http://target:80/".into()),
                    reachable: false,
                },
                super::super::membership::ActivityPeer {
                    node_id: survivor.into(),
                    raft_id: 3,
                    http_base: Some("https://survivor:443".into()),
                    reachable: true,
                },
            ],
        };
        let ids = vec![target.into(), survivor.into()];
        guard
            .roster_for_membership(&ids, Some(&identity))
            .expect("generic roster");
        assert!(matches!(
            guard.capture_removal_raft(2),
            Err(ClockRefusal::Unknown)
        ));
        let round = guard
            .roster_for_peer_directory(&roster)
            .expect("exact directory");
        assert!(guard.publish(
            round,
            BTreeMap::from([
                (target.into(), PeerClockOffset::Unknown),
                (
                    survivor.into(),
                    PeerClockOffset::Bounded {
                        offset_us: 0,
                        uncertainty_us: 1,
                        observed_at: Instant::now()
                    }
                ),
            ])
        ));
        let capture = guard
            .capture_removal_raft(2)
            .expect("target may remain Unknown");
        let original_time = capture.now_ms();
        assert!(guard
            .revalidate_removal_directory(&capture, &roster, target, 2, "local")
            .is_ok());
        roster.peers[0].http_base = Some("http://target".into());
        assert!(guard
            .revalidate_removal_directory(&capture, &roster, target, 2, "local")
            .is_ok());
        roster.peers[0].raft_id = 3;
        roster.peers[1].raft_id = 2;
        assert_eq!(
            guard.revalidate_removal_directory(&capture, &roster, target, 2, "local"),
            Err(ClockRefusal::GenerationChanged)
        );
        roster.peers[0].raft_id = 2;
        roster.peers[1].raft_id = 3;
        roster.peers[1].http_base = Some("https://different-survivor".into());
        assert_eq!(
            guard.revalidate_removal_directory(&capture, &roster, target, 2, "local"),
            Err(ClockRefusal::GenerationChanged)
        );
        guard
            .roster_for_peer_directory(&roster)
            .expect("new directory");
        assert_eq!(
            guard.revalidate_removal_capture(&capture),
            Err(ClockRefusal::GenerationChanged)
        );
        assert!(guard
            .snapshot()
            .peers
            .values()
            .all(|peer| matches!(peer, PeerClockOffset::Unknown)));
        assert_eq!(capture.now_ms(), original_time);
    }

    #[test]
    fn applied_membership_watch_invalidates_aba_proofs_without_a_probe_tick() {
        struct Source(Mutex<Option<ClockMembershipIdentity>>);
        impl ClockMembershipSource for Source {
            fn current(&self) -> Option<ClockMembershipIdentity> {
                self.0.lock().expect("fixture watch").clone()
            }
        }
        let source = Arc::new(Source(Mutex::new(None)));
        let guard = ClusterClockGuard::with_membership_source(source.clone());
        guard.set_enforced(true);
        assert_eq!(guard.acquire().err(), Some(ClockRefusal::Unknown));
        let unknown_empty = guard.roster(&[]);
        assert!(!guard.publish(unknown_empty, BTreeMap::new()));
        let identity = ClockMembershipIdentity {
            local_node: 1,
            log: (2, 1, 7),
            members: BTreeSet::from([1, 2]),
            voters: BTreeSet::from([1, 2]),
        };
        *source.0.lock().expect("fixture watch") = Some(identity.clone());
        assert_eq!(
            guard.roster_for_membership(&[], Some(&identity)),
            Err(ClockRefusal::Unknown),
            "remote coverage cannot be silently shortened"
        );
        let roster = ["peer".into()];
        let round = guard
            .roster_for_membership(&roster, Some(&identity))
            .expect("mapped applied roster");
        assert!(guard.publish(round, bounded(Instant::now())));
        let original = guard.acquire().expect("original bounded proof");
        let original_time = original.now_ms();
        let pending = guard
            .roster_for_membership(&roster, Some(&identity))
            .expect("original pending round");
        let newer = ClockMembershipIdentity {
            log: (3, 2, 9),
            ..identity.clone()
        };
        *source.0.lock().expect("fixture watch") = Some(newer.clone());
        // No prober ran: the actual consumer's local check catches raw ABA.
        assert_eq!(
            guard.revalidate(&original),
            Err(ClockRefusal::GenerationChanged)
        );
        assert_eq!(original.now_ms(), original_time);
        assert!(!guard.publish(pending, bounded(Instant::now())));
        assert_eq!(guard.acquire().err(), Some(ClockRefusal::Unknown));
        assert_eq!(
            guard.roster_for_membership(&roster, Some(&identity)),
            Err(ClockRefusal::GenerationChanged)
        );
        let round = guard
            .roster_for_membership(&roster, Some(&newer))
            .expect("new mapped applied roster");
        assert!(guard.publish(round, bounded(Instant::now())));
        let accepted = guard.acquire().expect("new bounded proof");
        let learner = ClockMembershipIdentity {
            voters: BTreeSet::from([1]),
            ..newer.clone()
        };
        *source.0.lock().expect("fixture watch") = Some(learner);
        assert_eq!(
            guard.revalidate(&accepted),
            Err(ClockRefusal::GenerationChanged)
        );
        *source.0.lock().expect("fixture watch") = None;
        assert_eq!(guard.acquire().err(), Some(ClockRefusal::Unknown));
        assert!(guard.roster_for_membership(&[], None).is_err());
        let singleton = ClockMembershipIdentity {
            log: (4, 1, 11),
            members: BTreeSet::from([1]),
            voters: BTreeSet::from([1]),
            ..identity
        };
        *source.0.lock().expect("fixture watch") = Some(singleton.clone());
        let empty = guard
            .roster_for_membership(&[], Some(&singleton))
            .expect("proved applied singleton");
        assert!(guard.publish(empty, BTreeMap::new()));
        assert!(guard.acquire().is_ok());
        assert_eq!(
            guard.revalidate(&original),
            Err(ClockRefusal::GenerationChanged)
        );
    }

    #[cfg(feature = "hiqlite-store")]
    struct FixedMembership(ClockMembershipIdentity);

    #[cfg(feature = "hiqlite-store")]
    impl ClockMembershipSource for FixedMembership {
        fn current(&self) -> Option<ClockMembershipIdentity> {
            Some(self.0.clone())
        }
    }

    #[cfg(feature = "hiqlite-store")]
    fn peer_uuid(raft_id: u64) -> String {
        format!("00000000-0000-0000-0000-{raft_id:012}")
    }

    /// An enforced guard bound to an applied membership with the given local
    /// node, members and voters, and an exact directory of every remote member.
    #[cfg(feature = "hiqlite-store")]
    fn membership_guard(
        local_node: u64,
        members: &[u64],
        voters: &[u64],
    ) -> (ClusterClockGuard, super::super::membership::ClockPeerRoster) {
        let identity = ClockMembershipIdentity {
            local_node,
            log: (2, 1, 7),
            members: members.iter().copied().collect(),
            voters: voters.iter().copied().collect(),
        };
        let guard =
            ClusterClockGuard::with_membership_source(Arc::new(FixedMembership(identity.clone())));
        guard.set_enforced(true);
        let roster = super::super::membership::ClockPeerRoster {
            membership: Some(identity),
            peers: members
                .iter()
                .filter(|raft_id| **raft_id != local_node)
                .map(|raft_id| super::super::membership::ActivityPeer {
                    node_id: peer_uuid(*raft_id),
                    raft_id: *raft_id,
                    http_base: Some(format!("https://node{raft_id}:443")),
                    reachable: true,
                })
                .collect(),
        };
        (guard, roster)
    }

    /// Publish one complete round: the listed raft ids get the given offset,
    /// every other remote member is Unknown.
    #[cfg(feature = "hiqlite-store")]
    fn publish_round(
        guard: &ClusterClockGuard,
        roster: &super::super::membership::ClockPeerRoster,
        bounded: &[(u64, i64)],
    ) {
        let round = guard
            .roster_for_peer_directory(roster)
            .expect("exact directory");
        let observations = roster
            .peers
            .iter()
            .map(|peer| {
                let observation = bounded
                    .iter()
                    .find(|(raft_id, _)| *raft_id == peer.raft_id)
                    .map_or(PeerClockOffset::Unknown, |(_, offset_us)| {
                        PeerClockOffset::Bounded {
                            offset_us: *offset_us,
                            uncertainty_us: 1_000,
                            observed_at: Instant::now(),
                        }
                    });
                (peer.node_id.clone(), observation)
            })
            .collect();
        assert!(guard.publish(round, observations));
    }

    /// K-06 learner rule. A stopped learner (non-voting member) has no
    /// observation; it must not refuse takeover, the expiry scan or a
    /// membership change on any node while every voter is bounded. An
    /// unobserved voter still refuses, a MEASURED learner beyond the bound
    /// refuses only its own routes and promotion (see
    /// `k06_skewed_learner_refuses_only_its_own_routes_and_promotion`), and
    /// promoting a learner requires that learner's own bound.
    #[cfg(feature = "hiqlite-store")]
    #[test]
    fn k06_stopped_learner_admits_when_voters_bounded_but_unobserved_voter_refuses() {
        let (guard, roster) = membership_guard(1, &[1, 2, 3, 4], &[1, 2, 3]);
        publish_round(&guard, &roster, &[(2, 0), (3, 0)]);
        let snapshot = guard.snapshot();
        assert_eq!(
            snapshot.state,
            ClusterClockState::Bounded {
                worst_abs_upper_us: 1_000
            }
        );
        assert_eq!(snapshot.unobserved_learners, 1);
        assert!(guard.acquire_for(ClockDecision::Takeover).is_ok());
        assert!(guard.acquire_for(ClockDecision::ExpiryScan).is_ok());
        assert!(guard
            .admit_for(ClockDecision::MembershipChange, guard.acquire())
            .is_ok());
        let metrics = guard.prometheus();
        assert!(metrics.contains("plurx_cluster_clock_unobserved_learners 1\n"));
        assert!(metrics.contains(&format!(
            "plurx_cluster_clock_observation_state{{peer=\"{}\",state=\"unknown\"}} 1\n",
            peer_uuid(4)
        )));
        assert!(
            metrics
                .lines()
                .filter(|line| line.starts_with("plurx_cluster_clock_refusals_total{"))
                .all(|line| line.ends_with(" 0")),
            "nothing refused: {metrics}"
        );

        // Promoting the unobserved learner makes it a voter: refused.
        assert_eq!(
            guard.admit_promotion_for(4, guard.acquire()).err(),
            Some(ClockRefusal::Unknown)
        );

        // An unobserved VOTER is still Incomplete, whatever the learner says.
        publish_round(&guard, &roster, &[(2, 0), (4, 0)]);
        assert_eq!(
            guard.snapshot().state,
            ClusterClockState::Incomplete {
                unknown_peers: 1,
                worst_abs_upper_us: 1_000
            }
        );
        assert_eq!(guard.snapshot().unobserved_learners, 0);
        assert_eq!(
            guard.acquire_for(ClockDecision::Takeover).err(),
            Some(ClockRefusal::Unknown)
        );
        assert_eq!(
            guard
                .admit_for(ClockDecision::MembershipChange, guard.acquire())
                .err(),
            Some(ClockRefusal::Unknown)
        );

        // A measured learner beyond the bound is not cluster-wide; it
        // refuses its own promotion.
        publish_round(&guard, &roster, &[(2, 0), (3, 0), (4, 2_500_000)]);
        assert!(guard.acquire_for(ClockDecision::Takeover).is_ok());
        assert_eq!(
            guard.admit_promotion_for(4, guard.acquire()).err(),
            Some(ClockRefusal::Offset)
        );

        // A bounded learner may be promoted; the ticket is re-checked against
        // the same target before submission.
        publish_round(&guard, &roster, &[(2, 0), (3, 0), (4, 0)]);
        let mut promotion = guard
            .admit_promotion_for(4, guard.acquire())
            .expect("bounded learner promotion");
        assert_eq!(guard.revalidate_promotion_for(4, &mut promotion), Ok(()));
        publish_round(&guard, &roster, &[(2, 0), (3, 0)]);
        assert!(guard.acquire().is_ok(), "the learner alone is excused");
        assert_eq!(
            guard.revalidate_promotion_for(4, &mut promotion),
            Err(ClockRefusal::Unknown),
            "but not as a promotion target"
        );
        assert_eq!(
            guard.admit_promotion_for(9, guard.acquire()).err(),
            Some(ClockRefusal::Unknown),
            "an unmapped target is never bounded"
        );
    }

    /// The local node may itself be a learner (it runs takeover for its own
    /// delegated sessions). Every voter is still its peer and must be
    /// bounded; another unobserved learner is excused; and promoting ITSELF
    /// needs only its own continuity, which the ticket already proves.
    #[cfg(feature = "hiqlite-store")]
    #[test]
    fn k06_local_learner_requires_every_voter_and_excuses_other_learners() {
        let (guard, roster) = membership_guard(4, &[1, 2, 3, 4, 5], &[1, 2, 3]);
        publish_round(&guard, &roster, &[(1, 0), (2, 0), (3, 0)]);
        assert_eq!(guard.snapshot().unobserved_learners, 1);
        assert!(guard.acquire_for(ClockDecision::Takeover).is_ok());
        assert!(guard.admit_promotion_for(4, guard.acquire()).is_ok());
        assert_eq!(
            guard.admit_promotion_for(5, guard.acquire()).err(),
            Some(ClockRefusal::Unknown)
        );
        publish_round(&guard, &roster, &[(1, 0), (3, 0)]);
        assert_eq!(
            guard.acquire_for(ClockDecision::Takeover).err(),
            Some(ClockRefusal::Unknown),
            "an unobserved voter refuses even a learner's own decisions"
        );
        assert_eq!(
            guard.admit_promotion_for(4, guard.acquire()).err(),
            Some(ClockRefusal::Unknown)
        );
    }

    /// The learner role is proved only from the exact applied directory bound
    /// to the membership watch. Without it every peer counts as a voter, so
    /// the exemption can never be reached by a directory-less roster.
    #[cfg(feature = "hiqlite-store")]
    #[test]
    fn k06_learner_role_needs_the_exact_applied_directory() {
        let (guard, roster) = membership_guard(1, &[1, 2, 3], &[1, 2]);
        publish_round(&guard, &roster, &[(2, 0)]);
        let inner = guard.inner.lock().expect("clock state lock");
        assert!(ClusterClockGuard::is_learner_peer(
            inner.membership.as_ref(),
            inner.peer_directory.as_ref(),
            &peer_uuid(3)
        ));
        assert!(!ClusterClockGuard::is_learner_peer(
            inner.membership.as_ref(),
            inner.peer_directory.as_ref(),
            &peer_uuid(2)
        ));
        assert!(
            !ClusterClockGuard::is_learner_peer(inner.membership.as_ref(), None, &peer_uuid(3)),
            "no exact directory: every peer is treated as a voter"
        );
        drop(inner);
        // A generic (directory-less) roster cannot prove a role: Unknown refuses.
        let generic = enforced();
        let ticket = generic.roster(&[peer_uuid(3)]);
        assert!(generic.publish(
            ticket,
            BTreeMap::from([(peer_uuid(3), PeerClockOffset::Unknown)])
        ));
        assert_eq!(generic.snapshot().unobserved_learners, 0);
        assert_eq!(generic.acquire().err(), Some(ClockRefusal::Unknown));

        // The production shape with the directory missing: the applied
        // membership watch IS bound (and names peer 3 a learner), but the
        // round was installed without the exact peer directory. The role is
        // then unproved and peer 3 counts as a voter.
        let identity = ClockMembershipIdentity {
            local_node: 1,
            log: (2, 1, 7),
            members: BTreeSet::from([1, 2, 3]),
            voters: BTreeSet::from([1, 2]),
        };
        let sourced =
            ClusterClockGuard::with_membership_source(Arc::new(FixedMembership(identity.clone())));
        sourced.set_enforced(true);
        let round = sourced
            .roster_for_membership(&[peer_uuid(2), peer_uuid(3)], Some(&identity))
            .expect("applied membership without a directory");
        assert!(sourced.publish(
            round,
            BTreeMap::from([
                (
                    peer_uuid(2),
                    PeerClockOffset::Bounded {
                        offset_us: 0,
                        uncertainty_us: 1_000,
                        observed_at: Instant::now(),
                    },
                ),
                (peer_uuid(3), PeerClockOffset::Unknown),
            ])
        ));
        {
            let inner = sourced.inner.lock().expect("clock state lock");
            assert!(inner.membership.is_some() && inner.peer_directory.is_none());
            assert!(!ClusterClockGuard::is_learner_peer(
                inner.membership.as_ref(),
                inner.peer_directory.as_ref(),
                &peer_uuid(3)
            ));
        }
        assert_eq!(sourced.snapshot().unobserved_learners, 0);
        assert_eq!(
            sourced.snapshot().state,
            ClusterClockState::Incomplete {
                unknown_peers: 1,
                worst_abs_upper_us: 1_000
            }
        );
        assert_eq!(sourced.acquire().err(), Some(ClockRefusal::Unknown));
        assert_eq!(
            sourced.acquire_for(ClockDecision::Takeover).err(),
            Some(ClockRefusal::Unknown)
        );
    }

    fn counted(guard: &ClusterClockGuard, family: &str, decision: &str, cause: &str) -> u64 {
        let prefix = format!("{family}{{decision=\"{decision}\",cause=\"{cause}\"}} ");
        guard
            .prometheus()
            .lines()
            .find_map(|line| line.strip_prefix(prefix.as_str()).map(str::to_owned))
            .expect("closed metric vocabulary")
            .parse()
            .expect("counter value")
    }

    /// K-06 review P1. Coverage excuses an unobserved learner, but a learner
    /// owns delegated media sessions whose lease expiry its own clock wrote.
    /// Takeover and the expiry scan therefore need the route's OWNER bounded:
    /// an unobserved learner's routes are not contested (enforced) until it is
    /// measured within the bound or leaves the roster, while a voter's routes
    /// are. Advisory mode contests both and counts the owner refusal.
    #[cfg(feature = "hiqlite-store")]
    #[test]
    fn k06_lease_owner_must_be_bounded_even_when_coverage_excuses_it() {
        let refusals = "plurx_cluster_clock_refusals_total";
        let advisory = "plurx_cluster_clock_advisory_refusals_total";
        let (guard, roster) = membership_guard(1, &[1, 2, 3, 4], &[1, 2, 3]);
        let guard = Arc::new(guard);
        publish_round(&guard, &roster, &[(2, 0), (3, 0)]);
        let learner = peer_uuid(4);
        let voter = peer_uuid(2);

        // The page as a whole is admitted: every voter is bounded.
        let page = guard
            .acquire_for(ClockDecision::ExpiryScan)
            .expect("voters bounded");
        assert_eq!(
            guard.admit_owner_for(ClockDecision::ExpiryScan, &page, &learner),
            Err(ClockRefusal::Unknown),
            "an unobserved learner's lease is not expired"
        );
        assert_eq!(
            guard.admit_owner_for(ClockDecision::ExpiryScan, &page, &voter),
            Ok(())
        );
        assert_eq!(
            guard.admit_owner_for(ClockDecision::ExpiryScan, &page, "not-a-member"),
            Ok(()),
            "an owner outside the proved roster is this node or a removed member"
        );
        assert_eq!(
            guard
                .acquire_owned_for_owner(ClockDecision::Takeover, &learner)
                .err(),
            Some(ClockRefusal::Unknown),
            "an unobserved learner's route is not taken over"
        );
        let voter_takeover = guard
            .acquire_owned_for_owner(ClockDecision::Takeover, &voter)
            .expect("bounded voter owner");
        assert_eq!(voter_takeover.revalidate(), Ok(()));
        assert_eq!(counted(&guard, refusals, "expiry_scan", "unknown"), 1);
        assert_eq!(counted(&guard, refusals, "takeover", "unknown"), 1);

        // Measured within the bound, the learner's routes are contestable;
        // the owner is re-checked on every revalidation of the takeover.
        publish_round(&guard, &roster, &[(2, 0), (3, 0), (4, 0)]);
        let learner_takeover = guard
            .acquire_owned_for_owner(ClockDecision::Takeover, &learner)
            .expect("bounded learner owner");
        publish_round(&guard, &roster, &[(2, 0), (3, 0)]);
        assert_eq!(
            learner_takeover.revalidate(),
            Err(ClockRefusal::Unknown),
            "the owner went unobserved before submission"
        );
        assert_eq!(voter_takeover.revalidate(), Ok(()));
        // A measured learner above the bound refuses its own routes only.
        publish_round(&guard, &roster, &[(2, 0), (3, 0), (4, 2_500_000)]);
        let page = guard
            .acquire_for(ClockDecision::ExpiryScan)
            .expect("voters bounded");
        assert_eq!(
            guard.admit_owner_for(ClockDecision::ExpiryScan, &page, &learner),
            Err(ClockRefusal::Offset)
        );
        assert_eq!(
            guard.admit_owner_for(ClockDecision::ExpiryScan, &page, &voter),
            Ok(())
        );

        // An unproved roster proves nothing about absence.
        publish_round(&guard, &roster, &[(2, 0), (3, 0)]);
        let page = guard
            .acquire_for(ClockDecision::ExpiryScan)
            .expect("bounded");
        guard.roster_failed();
        assert_eq!(
            guard.admit_owner_for(ClockDecision::ExpiryScan, &page, "not-a-member"),
            Err(ClockRefusal::Unknown)
        );

        // Advisory: contested as before, the refusal counted.
        publish_round(&guard, &roster, &[(2, 0), (3, 0)]);
        guard.set_enforced(false);
        let page = guard
            .acquire_for(ClockDecision::ExpiryScan)
            .expect("bounded");
        let before = counted(&guard, advisory, "expiry_scan", "unknown");
        assert_eq!(
            guard.admit_owner_for(ClockDecision::ExpiryScan, &page, &learner),
            Ok(())
        );
        assert_eq!(
            counted(&guard, advisory, "expiry_scan", "unknown"),
            before + 1
        );
        assert!(guard
            .acquire_owned_for_owner(ClockDecision::Takeover, &learner)
            .is_ok());
        assert_eq!(counted(&guard, advisory, "takeover", "unknown"), 1);

        // Once the learner leaves the committed roster, its routes are
        // contestable: its renewals are fenced by its removal.
        let (removed, roster) = membership_guard(1, &[1, 2, 3], &[1, 2, 3]);
        publish_round(&removed, &roster, &[(2, 0), (3, 0)]);
        let page = removed
            .acquire_for(ClockDecision::ExpiryScan)
            .expect("bounded");
        assert_eq!(
            removed.admit_owner_for(ClockDecision::ExpiryScan, &page, &learner),
            Ok(())
        );
    }

    /// 2026-10-10 incident: the non-voting learner stepped ~9.7 s and, for
    /// ~16 minutes, every voter's enforced expiry scan refused `offset`, so
    /// no node could fail a session over. A learner holds no vote: measured
    /// beyond the bound, it refuses only the routes it owns and its own
    /// promotion. A skewed VOTER is still cluster-wide.
    #[cfg(feature = "hiqlite-store")]
    #[test]
    fn k06_skewed_learner_refuses_only_its_own_routes_and_promotion() {
        let (guard, roster) = membership_guard(1, &[1, 2, 3, 4], &[1, 2, 3]);
        let guard = Arc::new(guard);
        let learner = peer_uuid(4);
        let voter = peer_uuid(2);
        for _ in 0..2 {
            publish_round(&guard, &roster, &[(2, 0), (3, 0), (4, 10_000_000)]);
        }
        let snapshot = guard.snapshot();
        assert_eq!(
            snapshot.state,
            ClusterClockState::Bounded {
                worst_abs_upper_us: 1_000
            },
            "the cluster-wide bound is over voters only"
        );
        assert!(
            !snapshot.readiness.is_unbounded(),
            "a skewed learner does not make a voter unready"
        );
        let page = guard
            .acquire_for(ClockDecision::ExpiryScan)
            .expect("voters bounded: the expiry scan runs");
        assert!(guard.acquire_for(ClockDecision::Takeover).is_ok());
        assert!(guard
            .admit_for(ClockDecision::MembershipChange, guard.acquire())
            .is_ok());
        assert_eq!(
            guard.admit_owner_for(ClockDecision::ExpiryScan, &page, &learner),
            Err(ClockRefusal::Offset),
            "the skewed learner's own leases are not expired"
        );
        assert_eq!(
            guard.admit_owner_for(ClockDecision::ExpiryScan, &page, &voter),
            Ok(())
        );
        assert_eq!(
            guard
                .acquire_owned_for_owner(ClockDecision::Takeover, &learner)
                .err(),
            Some(ClockRefusal::Offset)
        );
        assert!(guard
            .acquire_owned_for_owner(ClockDecision::Takeover, &voter)
            .is_ok());
        assert_eq!(
            guard.admit_promotion_for(4, guard.acquire()).err(),
            Some(ClockRefusal::Offset),
            "a skewed learner is never promoted to voter"
        );

        publish_round(&guard, &roster, &[(2, 10_000_000), (3, 0), (4, 0)]);
        assert_eq!(
            guard.acquire_for(ClockDecision::ExpiryScan).err(),
            Some(ClockRefusal::Offset),
            "a skewed voter still refuses cluster-wide"
        );
    }

    /// K-06 review P3(b). One promotion attempt counts at most one advisory
    /// refusal, however many pre-submission re-checks it crosses; enforced,
    /// the first refusal is counted and ends the attempt.
    #[cfg(feature = "hiqlite-store")]
    #[test]
    fn k06_one_promotion_attempt_counts_one_advisory_refusal() {
        let advisory = "plurx_cluster_clock_advisory_refusals_total";
        let refusals = "plurx_cluster_clock_refusals_total";
        let (guard, roster) = membership_guard(1, &[1, 2, 3, 4], &[1, 2, 3]);
        guard.set_enforced(false);
        publish_round(&guard, &roster, &[(2, 0), (3, 0)]);
        // Refused at admission: counted there, never again for this attempt.
        let mut attempt = guard
            .admit_promotion_for(4, guard.acquire())
            .expect("advisory admits");
        assert_eq!(counted(&guard, advisory, "membership_change", "unknown"), 1);
        assert_eq!(guard.revalidate_promotion_for(4, &mut attempt), Ok(()));
        assert_eq!(guard.revalidate_promotion_for(4, &mut attempt), Ok(()));
        assert_eq!(counted(&guard, advisory, "membership_change", "unknown"), 1);

        // Admitted cleanly, then refused at both re-checks: counted once.
        publish_round(&guard, &roster, &[(2, 0), (3, 0), (4, 0)]);
        let mut attempt = guard
            .admit_promotion_for(4, guard.acquire())
            .expect("bounded learner");
        publish_round(&guard, &roster, &[(2, 0), (3, 0)]);
        assert_eq!(guard.revalidate_promotion_for(4, &mut attempt), Ok(()));
        assert_eq!(guard.revalidate_promotion_for(4, &mut attempt), Ok(()));
        assert_eq!(counted(&guard, advisory, "membership_change", "unknown"), 2);

        // Enforced, the refusal is counted and ends the attempt.
        guard.set_enforced(true);
        publish_round(&guard, &roster, &[(2, 0), (3, 0), (4, 0)]);
        let mut attempt = guard
            .admit_promotion_for(4, guard.acquire())
            .expect("bounded learner");
        publish_round(&guard, &roster, &[(2, 0), (3, 0)]);
        assert_eq!(
            guard.revalidate_promotion_for(4, &mut attempt),
            Err(ClockRefusal::Unknown)
        );
        assert_eq!(counted(&guard, refusals, "membership_change", "unknown"), 1);
        assert_eq!(counted(&guard, advisory, "membership_change", "unknown"), 2);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClusterClockState {
    NoPeers,
    Bounded {
        worst_abs_upper_us: i64,
    },
    Incomplete {
        unknown_peers: usize,
        worst_abs_upper_us: i64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockDecisionTicket {
    pub clock_generation: u64,
    pub state_generation: u64,
    pub now_ms: i64,
}

/// Typed local refusal; it never establishes a submitted proposal's outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ClockRefusal {
    #[error("clock coverage is incomplete or expired")]
    Unknown,
    #[error("clock offset upper bound exceeds the safety limit")]
    Offset,
    #[error("local wall clock continuity changed")]
    LocalDiscontinuity,
    #[error("clock decision evidence changed")]
    GenerationChanged,
}

/// The code every clock refusal carries on the wire, in the membership API's
/// error body and at the front of a refused Raft membership request's message.
pub const CLOCK_REFUSAL_CODE: &str = "cluster_clock_unbounded";

/// Closed metric vocabulary: no target, session, or caller-supplied labels.
#[derive(Clone, Copy, Debug)]
pub enum ClockDecision {
    Takeover,
    MembershipChange,
    ExpiryScan,
}

impl ClockDecision {
    const ALL: [Self; 3] = [Self::Takeover, Self::MembershipChange, Self::ExpiryScan];

    const fn index(self) -> usize {
        match self {
            Self::Takeover => 0,
            Self::MembershipChange => 1,
            Self::ExpiryScan => 2,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Takeover => "takeover",
            Self::MembershipChange => "membership_change",
            Self::ExpiryScan => "expiry_scan",
        }
    }
}

impl ClockRefusal {
    const ALL: [Self; 4] = [
        Self::Offset,
        Self::Unknown,
        Self::LocalDiscontinuity,
        Self::GenerationChanged,
    ];

    const fn index(self) -> usize {
        match self {
            Self::Offset => 0,
            Self::Unknown => 1,
            Self::LocalDiscontinuity => 2,
            Self::GenerationChanged => 3,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Offset => "offset",
            Self::Unknown => "unknown",
            Self::LocalDiscontinuity => "local_discontinuity",
            Self::GenerationChanged => "generation_changed",
        }
    }
}

/// An acquisition proof belongs to this exact shared guard, not another node's
/// equal-looking generations. Unlike a measurement ticket it cannot be forged.
///
/// Its admission generation changes only on evidence that matters to the
/// decision (local wall discontinuity, membership/roster identity change or
/// roster failure). An ordinary completed measurement round does not
/// invalidate it; revalidation re-checks the current policy instead.
#[derive(Clone, Copy)]
pub struct ClockAcquisitionTicket<'guard> {
    guard: &'guard ClusterClockGuard,
    decision: ClockDecisionTicket,
    admission_generation: u64,
    /// Set once this attempt's advisory refusal has been counted, so a later
    /// re-check of the same attempt does not count it again.
    advisory_counted: bool,
}

/// An original Linux elapsed-time anchor captured by this exact clock guard.
/// This is a negative deadline condition, never native acquisition, capacity,
/// native absence, or release authority. Its fields cannot be reconstructed
/// from public generation counters or an authenticated peer timestamp.
///
/// The platform contract is Linux CLOCK_BOOTTIME with a healthy kernel clock
/// rate. BOOTTIME advances across suspend. Causal grant ordering removes clock
/// offset and transport delay; it cannot certify arbitrary hardware/VM clock
/// rate defects. Unknown samples and known continuity changes fail closed.
#[derive(Clone)]
pub struct ContinuousClockCapture {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    identity: u64,
    monotonic_before: Instant,
    guard: Arc<ClusterClockGuard>,
    decision: ClockDecisionTicket,
    admission_generation: u64,
    captured_ns: u64,
}

/// Which evidence minted a continuous deadline. Diagnostics and tests only:
/// no entry seam branches on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContinuousMint {
    /// Local evidence only: a create's own ingress capture, or the worker's
    /// inert CONTROL cutoff at registration.
    Local,
    /// A worker accepted a coordinator's grant under the strict cluster policy.
    ClusterGrant,
}

/// Where a continuous deadline was refused, for the refusal counter. Closed
/// vocabulary: no target, session or caller-supplied labels.
#[derive(Clone, Copy)]
enum ContinuousSeam {
    Grant,
    Entry,
}

impl ContinuousSeam {
    const ALL: [Self; 2] = [Self::Grant, Self::Entry];

    const fn index(self) -> usize {
        match self {
            Self::Grant => 0,
            Self::Entry => 1,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Grant => "grant",
            Self::Entry => "entry",
        }
    }
}

/// One immutable cutoff on the SAME original continuous anchor. Cloning this
/// value retains its deadline and guard identity; it never samples a new start.
///
/// Cluster evidence (roster, peer offsets, admission generation) is checked
/// only where a deadline crosses nodes: `grant_deadline_after` and
/// `grant_remaining`. Once accepted, the deadline closes only on local
/// evidence (`entry_remaining`): BOOTTIME reaching the cutoff, an unreadable
/// BOOTTIME, or a local wall/monotonic discontinuity. A missed peer probe or
/// a roster read timeout cannot close work that was already admitted.
#[derive(Clone)]
pub struct ContinuousDeadline {
    capture: ContinuousClockCapture,
    cutoff_ns: u64,
    mint: ContinuousMint,
}

impl ContinuousClockCapture {
    /// Fixed arithmetic only: the cutoff is the original anchor plus the
    /// allowance, never the time of this call.
    fn deadline(
        &self,
        allowance: Duration,
        mint: ContinuousMint,
    ) -> Result<ContinuousDeadline, ClockRefusal> {
        let nanos = u64::try_from(allowance.as_nanos()).map_err(|_| ClockRefusal::Unknown)?;
        let cutoff_ns = self
            .captured_ns
            .checked_add(nanos)
            .ok_or(ClockRefusal::Unknown)?;
        Ok(ContinuousDeadline {
            capture: self.clone(),
            cutoff_ns,
            mint,
        })
    }

    /// Local mint: fix a cutoff from the original anchor, validated on local
    /// evidence only. A delayed caller therefore expires instead of receiving
    /// a fresh window. Used by local creates and the worker's CONTROL cutoff.
    pub fn deadline_after(&self, allowance: Duration) -> Result<ContinuousDeadline, ClockRefusal> {
        let deadline = self.deadline(allowance, ContinuousMint::Local)?;
        deadline.entry_window()?;
        Ok(deadline)
    }

    /// Grant mint: the same arithmetic on the same anchor, admitted only
    /// under the strict cluster policy (same guard, unchanged continuity,
    /// the admission generation captured at W0, CURRENT acquisition
    /// policy). The operator's advisory switch never softens it.
    pub fn grant_deadline_after(
        &self,
        allowance: Duration,
    ) -> Result<ContinuousDeadline, ClockRefusal> {
        let result = self
            .deadline(allowance, ContinuousMint::ClusterGrant)
            .and_then(|deadline| deadline.grant_window().map(|_| deadline));
        self.guard.count_continuous(ContinuousSeam::Grant, result)
    }
}

impl ContinuousDeadline {
    /// Internal replay identity only. Equal public counters alone cannot
    /// substitute another guard, original anchor or fixed cutoff.
    #[cfg(target_os = "linux")]
    pub(crate) fn same_original(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.capture.guard, &other.capture.guard)
            && self.capture.identity == other.capture.identity
            && self.cutoff_ns == other.cutoff_ns
    }
    /// Narrow entry on this original continuous anchor. The scheduling
    /// instant supplies a conservative offset, without taking a new capture
    /// or extending the cutoff the caller already holds.
    #[cfg(target_os = "linux")]
    pub(crate) fn narrow_entry_to(&self, cutoff: Instant) -> Result<Self, ClockRefusal> {
        let offset = cutoff
            .checked_duration_since(self.capture.monotonic_before)
            .ok_or(ClockRefusal::Unknown)?;
        let mut narrowed = self.capture.deadline(offset, self.mint)?;
        narrowed.cutoff_ns = narrowed.cutoff_ns.min(self.cutoff_ns);
        narrowed.entry_window()?;
        Ok(narrowed)
    }

    /// A conservative local scheduling instant paired BEFORE the original
    /// BOOTTIME read. This never replaces entry_remaining(): the standard
    /// monotonic clock may pause during suspend, so native entry retains this
    /// whole value.
    pub fn monotonic_cutoff(&self) -> Result<Instant, ClockRefusal> {
        let nanos = self
            .cutoff_ns
            .checked_sub(self.capture.captured_ns)
            .ok_or(ClockRefusal::Unknown)?;
        self.capture
            .monotonic_before
            .checked_add(Duration::from_nanos(nanos))
            .ok_or(ClockRefusal::Unknown)
    }

    /// The evidence this deadline was minted on.
    #[must_use]
    pub fn mint(&self) -> ContinuousMint {
        self.mint
    }

    /// Local entry: serialized local continuity on this capture's own guard
    /// plus BOOTTIME now in `[captured, cutoff)`. An unreadable BOOTTIME, a
    /// backwards sample, a moved local clock generation or a reached cutoff
    /// fails closed. Cluster evidence is deliberately not consulted, so a
    /// roster hiccup or a stale peer sample cannot close admitted work. This
    /// is the only query entry seams use. Expiry only rejects new work;
    /// owners still join/close acquired work through their original APIs.
    pub fn entry_remaining(&self) -> Result<Duration, ClockRefusal> {
        let result = self.entry_window();
        self.capture
            .guard
            .count_continuous(ContinuousSeam::Entry, result)
    }

    /// Grant-time: the strict cluster policy plus the same BOOTTIME window.
    /// Only a coordinator deriving a cross-node grant uses it.
    pub fn grant_remaining(&self) -> Result<Duration, ClockRefusal> {
        let result = self.grant_window();
        self.capture
            .guard
            .count_continuous(ContinuousSeam::Grant, result)
    }

    fn entry_window(&self) -> Result<Duration, ClockRefusal> {
        let mut remaining = None;
        self.capture
            .guard
            .revalidate_local_with(self.capture.decision, |_| {
                remaining = Some(self.boottime_window()?);
                Ok(())
            })?;
        remaining.ok_or(ClockRefusal::Unknown)
    }

    fn grant_window(&self) -> Result<Duration, ClockRefusal> {
        let ticket = ClockAcquisitionTicket {
            guard: &self.capture.guard,
            decision: self.capture.decision,
            admission_generation: self.capture.admission_generation,
            advisory_counted: false,
        };
        let mut remaining = None;
        self.capture.guard.revalidate_strict_with(&ticket, |_| {
            remaining = Some(self.boottime_window()?);
            Ok(())
        })?;
        remaining.ok_or(ClockRefusal::Unknown)
    }

    /// BOOTTIME now against the fixed original window, read under the
    /// caller's serialized guard state.
    fn boottime_window(&self) -> Result<Duration, ClockRefusal> {
        let now = self.capture.guard.boottime_ns()?;
        if now < self.capture.captured_ns {
            return Err(ClockRefusal::LocalDiscontinuity);
        }
        self.cutoff_ns
            .checked_sub(now)
            .filter(|value| *value != 0)
            .map(Duration::from_nanos)
            .ok_or(ClockRefusal::Unknown)
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn continuous_clock_ns() -> Result<u64, ClockRefusal> {
    let mut sample = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: sample points to writable timespec storage; success initializes
    // it before assume_init. CLOCK_BOOTTIME is read-only and owns no native fd.
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, sample.as_mut_ptr()) } != 0 {
        return Err(ClockRefusal::Unknown);
    }
    // SAFETY: the successful clock_gettime initialized this exact timespec.
    let sample = unsafe { sample.assume_init() };
    if !(0..1_000_000_000).contains(&sample.tv_nsec) {
        return Err(ClockRefusal::Unknown);
    }
    u64::try_from(sample.tv_sec)
        .ok()
        .and_then(|seconds| seconds.checked_mul(1_000_000_000))
        .and_then(|nanos| nanos.checked_add(u64::try_from(sample.tv_nsec).ok()?))
        .ok_or(ClockRefusal::Unknown)
}

#[cfg(not(target_os = "linux"))]
fn continuous_clock_ns() -> Result<u64, ClockRefusal> {
    Err(ClockRefusal::Unknown)
}

/// Original node-local observation for a reduction, not admission by itself.
/// Only an exact durable removal fence can qualify exclusion of its target.
#[cfg(feature = "hiqlite-store")]
pub struct ClockRemovalCapture<'guard> {
    guard: &'guard ClusterClockGuard,
    decision: ClockDecisionTicket,
    admission_generation: u64,
    /// None only for an advisory capture minted while enforcement is off and
    /// coverage was unavailable; strict checks then refuse, and are softened.
    membership: Option<ClockMembershipIdentity>,
    peers: BTreeMap<String, PeerClockOffset>,
    directory: Option<BTreeMap<String, (u64, String)>>,
    target: RemovalTarget,
    captured_at: Instant,
    reachability_stable: bool,
}

#[cfg(feature = "hiqlite-store")]
enum RemovalTarget {
    Node(String),
    Raft(u64),
}

#[cfg(feature = "hiqlite-store")]
impl ClockRemovalCapture<'_> {
    #[must_use]
    pub fn now_ms(&self) -> i64 {
        self.decision.now_ms
    }

    /// A wall-age comparison is unavailable for the entire original operation
    /// when it began inside a post-step stabilization window. Waiting cannot
    /// renew this capture into a new reachability observation.
    #[must_use]
    pub(crate) fn permits_wall_reachability(&self) -> bool {
        self.reachability_stable
    }

    pub(crate) fn remaining_removal_budget(&self) -> Option<Duration> {
        Duration::from_secs(15)
            .checked_sub(Instant::now().checked_duration_since(self.captured_at)?)
            .filter(|remaining| !remaining.is_zero())
    }

    fn matches_target(&self, node_id: &str, raft_id: u64) -> bool {
        match &self.target {
            RemovalTarget::Node(expected) => expected == node_id,
            RemovalTarget::Raft(expected) => *expected == raft_id,
        }
    }
}

impl ClockAcquisitionTicket<'_> {
    /// Bind this original value to the caller's expiry query/proposal. A later
    /// revalidation never replaces it with a fresh wall reading.
    #[must_use]
    pub fn now_ms(&self) -> i64 {
        self.decision.now_ms
    }
}

/// A detached preparation task carries the same opaque proof and original
/// caller time. Owning the exact guard does not mint a new decision or let a
/// caller reconstruct authority from public measurement generations.
pub struct OwnedClockAcquisitionTicket {
    guard: Arc<ClusterClockGuard>,
    decision: ClockDecisionTicket,
    admission_generation: u64,
    consumer: ClockDecision,
    /// The node whose lease this decision spends, re-checked on every
    /// revalidation (see [`ClusterClockGuard::acquire_owned_for_owner`]).
    owner: Option<String>,
}

impl OwnedClockAcquisitionTicket {
    #[must_use]
    pub fn now_ms(&self) -> i64 {
        self.decision.now_ms
    }

    /// Only before initial submission. An already submitted, commit-unknown
    /// proposal must continue its exact reconciliation without this admission.
    pub fn revalidate(&self) -> Result<(), ClockRefusal> {
        let ticket = ClockAcquisitionTicket {
            guard: &self.guard,
            decision: self.decision,
            admission_generation: self.admission_generation,
            advisory_counted: false,
        };
        let strict = self.guard.revalidate_strict_with(&ticket, |inner| {
            self.owner.as_deref().map_or(Ok(()), |owner| {
                ClusterClockGuard::owner_policy(inner, owner)
            })
        });
        self.guard.decide(Some(self.consumer), strict)
    }
}

/// Passive facts from completed observation rounds, not readiness polls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClockReadiness {
    consecutive_violating_rounds: u8,
}

impl ClockReadiness {
    #[must_use]
    pub fn is_unbounded(self) -> bool {
        self.consecutive_violating_rounds >= 2
    }
}

#[derive(Clone, Debug)]
pub struct ClockSnapshot {
    pub state: ClusterClockState,
    pub peers: BTreeMap<String, PeerClockOffset>,
    /// Committed non-voting learners in `peers` with no usable observation.
    /// They are reported here and in the per-peer state gauge, but they do
    /// not make `state` Incomplete: a learner holds no vote, so a stopped or
    /// unanswering one must not refuse every node's guarded decisions. A
    /// learner that IS measured still contributes its upper bound, and a
    /// promotion of a learner still requires that learner to be bounded.
    pub unobserved_learners: usize,
    pub clock_generation: u64,
    pub state_generation: u64,
    pub discontinuities: u64,
    pub unknown_rounds: u64,
    pub readiness: ClockReadiness,
}

struct ClockInner {
    snapshot: ClockSnapshot,
    /// Bumped only by decision-relevant evidence: local discontinuity,
    /// membership/roster identity change, or roster failure. Separate from
    /// the per-round `state_generation` that measurement publication uses.
    admission_generation: u64,
    roster_proved: bool,
    /// The fixed continuity anchor; `None` refuses the next check.
    anchor: Option<WallAnchor>,
    standalone: bool,
    roster_observed_at: Option<Instant>,
    membership: Option<ClockMembershipIdentity>,
    last_discontinuity: Option<Instant>,
    peer_directory: Option<BTreeMap<String, (u64, String)>>,
}

pub struct ClusterClockGuard {
    inner: Mutex<ClockInner>,
    membership_source: Option<Arc<dyn ClockMembershipSource>>,
    authority_reads: AtomicU64,
    /// Operator switch (Developer settings), default off. While off, every
    /// admission entry point admits and only records what it WOULD refuse.
    enforced: AtomicBool,
    refusals: [[AtomicU64; 4]; 3],
    advisory_refusals: [[AtomicU64; 4]; 3],
    /// Continuous create-deadline refusals by seam (grant, entry) and cause.
    continuous_refusals: [[AtomicU64; 4]; 2],
    /// Held BOOTTIME for tests of this guard's cutoffs; 0 reads the real one.
    /// Other crates' tests reach it through `fixtures`, which no shipping
    /// build enables.
    #[cfg(all(any(test, feature = "fixtures"), target_os = "linux"))]
    held_boottime_ns: AtomicU64,
}

fn wall_ms() -> Option<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|value| i64::try_from(value.as_millis()).ok())
}

/// One wall-clock reading and the monotonic instants on either side of it. The
/// wall was read somewhere inside that bracket; where is not known.
#[derive(Clone, Copy, Debug)]
struct WallReading {
    before: Instant,
    wall_ms: Option<i64>,
    after: Instant,
}

impl WallReading {
    /// A wider bracket means this thread was paused between the reads. It is
    /// read again, because an anchor keeps its bracket for as long as it lives
    /// and a wall step up to that width could hide inside it.
    const SETTLED: Duration =
        Duration::from_millis(CLOCK_LOCAL_DISCONTINUITY_TOLERANCE_MS as u64 / 10);
    const ATTEMPTS: usize = 5;

    /// Read until the bracket is settled, at most `ATTEMPTS` times. The last
    /// reading is returned either way: unsettled, it still bounds one check,
    /// but it never becomes an anchor.
    fn take(mut wall: impl FnMut() -> Option<i64>) -> Self {
        let mut attempt = 1;
        loop {
            let before = Instant::now();
            let wall_ms = wall();
            let after = Instant::now();
            let reading = Self {
                before,
                wall_ms,
                after,
            };
            if reading.settled() || attempt == Self::ATTEMPTS {
                return reading;
            }
            attempt += 1;
        }
    }

    fn settled(&self) -> bool {
        self.after.saturating_duration_since(self.before) <= Self::SETTLED
    }

    fn anchor(&self) -> Option<WallAnchor> {
        self.wall_ms
            .filter(|_| self.settled())
            .map(|wall_ms| WallAnchor {
                before: self.before,
                wall_ms,
                after: self.after,
            })
    }
}

/// A settled, representable reading that later readings are compared with.
#[derive(Clone, Copy, Debug)]
struct WallAnchor {
    before: Instant,
    wall_ms: i64,
    after: Instant,
}

impl WallAnchor {
    /// Whether the wall advanced by what the monotonic clock allows between
    /// the two readings. Both are brackets, so the least elapsed time runs
    /// from the end of the anchor to the start of the reading, and the most
    /// from the start of the anchor to the end of the reading.
    fn continues_to(&self, reading: &WallReading) -> bool {
        let Some(wall_ms) = reading.wall_ms else {
            return false;
        };
        let advanced = i128::from(wall_ms) - i128::from(self.wall_ms);
        let least = reading
            .before
            .saturating_duration_since(self.after)
            .as_millis() as i128;
        let most = reading
            .after
            .saturating_duration_since(self.before)
            .as_millis() as i128;
        let tolerance = i128::from(CLOCK_LOCAL_DISCONTINUITY_TOLERANCE_MS);
        (least - tolerance..=most + tolerance).contains(&advanced)
    }
}

impl ClusterClockGuard {
    #[must_use]
    pub fn new(replicated: bool) -> Self {
        Self::with_wall(replicated, wall_ms)
    }

    fn with_wall(replicated: bool, wall: impl FnMut() -> Option<i64>) -> Self {
        Self {
            membership_source: None,
            authority_reads: AtomicU64::new(0),
            enforced: AtomicBool::new(false),
            refusals: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU64::new(0))),
            advisory_refusals: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU64::new(0))),
            continuous_refusals: std::array::from_fn(|_| {
                std::array::from_fn(|_| AtomicU64::new(0))
            }),
            #[cfg(all(any(test, feature = "fixtures"), target_os = "linux"))]
            held_boottime_ns: AtomicU64::new(0),
            inner: Mutex::new(ClockInner {
                admission_generation: 0,
                snapshot: ClockSnapshot {
                    state: if replicated {
                        ClusterClockState::Incomplete {
                            unknown_peers: 1,
                            worst_abs_upper_us: 0,
                        }
                    } else {
                        ClusterClockState::NoPeers
                    },
                    peers: BTreeMap::new(),
                    unobserved_learners: 0,
                    clock_generation: 0,
                    state_generation: 0,
                    discontinuities: 0,
                    unknown_rounds: 0,
                    readiness: ClockReadiness::default(),
                },
                roster_proved: !replicated,
                anchor: WallReading::take(wall).anchor(),
                standalone: !replicated,
                roster_observed_at: None,
                membership: None,
                last_discontinuity: None,
                peer_directory: None,
            }),
        }
    }

    /// Share this exact watch-backed guard with all node-local consumers.
    /// A closed or newly changed watch immediately invalidates prior coverage;
    /// it never establishes an empty roster from an absent directory.
    #[must_use]
    pub fn with_membership_source(source: Arc<dyn ClockMembershipSource>) -> Self {
        let mut guard = Self::new(true);
        guard.membership_source = Some(source);
        guard
    }

    fn refresh_membership(&self, inner: &mut ClockInner) {
        let Some(source) = &self.membership_source else {
            return;
        };
        let current = source.current();
        if current != inner.membership || (current.is_none() && inner.roster_proved) {
            inner.membership = current;
            inner.roster_proved = false;
            inner.peer_directory = None;
            inner.roster_observed_at = None;
            inner.snapshot.state_generation += 1;
            inner.admission_generation += 1;
            inner.snapshot.readiness = ClockReadiness::default();
            for peer in inner.snapshot.peers.values_mut() {
                *peer = PeerClockOffset::Unknown;
            }
            Self::recompute(inner);
        }
    }

    /// Capture one original continuous elapsed-time anchor on LOCAL evidence
    /// only. The first sample precedes the potentially contended clock-state
    /// lock, so waiting here cannot renew the original create/registration
    /// budget. Under the lock local continuity is checked and a second
    /// BOOTTIME read must not precede the first. The clock and admission
    /// generations are retained from THIS guard so a later grant can require
    /// the admission evidence to be unchanged since W0; cluster policy itself
    /// is not consulted here (see `grant_deadline_after`). This API does not
    /// use decide(): advisory mode cannot soften a grant.
    pub fn capture_continuous(self: &Arc<Self>) -> Result<ContinuousClockCapture, ClockRefusal> {
        // This private identity distinguishes independent captures even if
        // platform clock resolution gives them equal timestamp/counter data.
        static NEXT_CAPTURE: AtomicU64 = AtomicU64::new(1);
        let monotonic_before = Instant::now();
        let captured_ns = self.boottime_ns()?;
        let identity = NEXT_CAPTURE
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                current.checked_add(1)
            })
            .map_err(|_| ClockRefusal::Unknown)?;
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Refresh only so the retained admission generation is current; a
        // membership change is a grant-time refusal, never a capture one.
        self.refresh_membership(&mut inner);
        let generation = inner.snapshot.clock_generation;
        let decision = Self::continuity(&mut inner, WallReading::take(wall_ms));
        if decision.clock_generation != generation || self.boottime_ns()? < captured_ns {
            return Err(ClockRefusal::LocalDiscontinuity);
        }
        Ok(ContinuousClockCapture {
            identity,
            monotonic_before,
            guard: Arc::clone(self),
            decision,
            admission_generation: inner.admission_generation,
            captured_ns,
        })
    }

    /// BOOTTIME as this guard's captures and cutoffs read it.
    fn boottime_ns(&self) -> Result<u64, ClockRefusal> {
        #[cfg(all(any(test, feature = "fixtures"), target_os = "linux"))]
        {
            let held = self.held_boottime_ns.load(Ordering::Relaxed);
            if held != 0 {
                return Ok(held);
            }
        }
        continuous_clock_ns()
    }

    /// Stop BOOTTIME for this guard at its current value, so a host pause
    /// cannot expire a cutoff the test still needs live.
    #[cfg(all(any(test, feature = "fixtures"), target_os = "linux"))]
    pub fn hold_boottime_for_test(&self) {
        let now = continuous_clock_ns().expect("actual Linux clock");
        self.held_boottime_ns.store(now, Ordering::Relaxed);
    }

    /// Move a held BOOTTIME forward, in place of sleeping past a cutoff.
    #[cfg(all(any(test, feature = "fixtures"), target_os = "linux"))]
    pub fn advance_held_boottime_for_test(&self, by: Duration) {
        let by = u64::try_from(by.as_nanos()).expect("test advance fits");
        let held = self.held_boottime_ns.fetch_add(by, Ordering::Relaxed);
        assert_ne!(held, 0, "hold BOOTTIME before advancing it");
    }

    /// Count a continuous-deadline refusal at its seam; pass the result on.
    fn count_continuous<T>(
        &self,
        seam: ContinuousSeam,
        result: Result<T, ClockRefusal>,
    ) -> Result<T, ClockRefusal> {
        if let Err(cause) = &result {
            self.continuous_refusals[seam.index()][cause.index()].fetch_add(1, Ordering::Relaxed);
        }
        result
    }

    /// Apply the operator's enforcement setting. Off (the default) makes
    /// every admission entry point admit; refusals it would have made are
    /// counted in `plurx_cluster_clock_advisory_refusals_total` instead.
    pub fn set_enforced(&self, enforced: bool) {
        self.enforced.store(enforced, Ordering::SeqCst);
    }

    #[must_use]
    pub fn is_enforced(&self) -> bool {
        self.enforced.load(Ordering::SeqCst)
    }

    /// Enforced refusals since process start (decisions and continuous
    /// create deadlines together), by cause label. Advisory refusals are
    /// not here: they were admitted.
    #[must_use]
    pub fn refusals_by_cause(&self) -> Vec<(&'static str, u64)> {
        ClockRefusal::ALL
            .into_iter()
            .map(|cause| {
                let decisions: u64 = self
                    .refusals
                    .iter()
                    .map(|row| row[cause.index()].load(Ordering::Relaxed))
                    .sum();
                let continuous: u64 = self
                    .continuous_refusals
                    .iter()
                    .map(|row| row[cause.index()].load(Ordering::Relaxed))
                    .sum();
                (cause.label(), decisions.saturating_add(continuous))
            })
            .collect()
    }

    /// Pure, uncounted inspection of the current evidence against the
    /// admission policy, regardless of enforcement. This mints nothing and is
    /// what diagnostics and observation barriers use; consumers use
    /// `acquire`/`acquire_for`/`admit_for`.
    pub fn check_evidence(&self) -> Result<(), ClockRefusal> {
        self.capture().1
    }

    /// Apply enforcement to a strict result. Only actual consumer entry
    /// points pass a decision; pure inspection stays uncounted.
    fn decide(
        &self,
        decision: Option<ClockDecision>,
        strict: Result<(), ClockRefusal>,
    ) -> Result<(), ClockRefusal> {
        let Err(cause) = strict else {
            return Ok(());
        };
        let enforced = self.is_enforced();
        if let Some(decision) = decision {
            let counters = if enforced {
                &self.refusals
            } else {
                &self.advisory_refusals
            };
            counters[decision.index()][cause.index()].fetch_add(1, Ordering::Relaxed);
        }
        if enforced {
            Err(cause)
        } else {
            Ok(())
        }
    }

    /// One serialized continuity/state read: the ticket for the current
    /// generations plus whether the strict policy admits it.
    fn capture(&self) -> (ClockAcquisitionTicket<'_>, Result<(), ClockRefusal>) {
        self.capture_with(|_| Ok(()))
    }

    /// `capture` plus a decision-specific check read under the SAME lock.
    fn capture_with(
        &self,
        also: impl FnOnce(&ClockInner) -> Result<(), ClockRefusal>,
    ) -> (ClockAcquisitionTicket<'_>, Result<(), ClockRefusal>) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.refresh_membership(&mut inner);
        let generation = inner.snapshot.clock_generation;
        let decision = Self::continuity(&mut inner, WallReading::take(wall_ms));
        let strict = if decision.clock_generation == generation {
            Self::acquisition_policy(&inner).and_then(|()| also(&inner))
        } else {
            Err(ClockRefusal::LocalDiscontinuity)
        };
        (
            ClockAcquisitionTicket {
                guard: self,
                decision,
                admission_generation: inner.admission_generation,
                advisory_counted: false,
            },
            strict,
        )
    }

    /// Synchronously check fixed wall/monotonic continuity, serialized with evidence.
    #[must_use]
    pub fn ticket(&self) -> ClockDecisionTicket {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.refresh_membership(&mut inner);
        Self::continuity(&mut inner, WallReading::take(wall_ms))
    }

    /// Prepare a pure acquisition proof from one serialized continuity/state
    /// read. Future consumers must revalidate immediately before submission.
    /// This does not submit, count a production refusal, or cancel an existing
    /// commit-unknown proposal.
    /// While enforcement is off this always admits (uncounted).
    pub fn acquire(&self) -> Result<ClockAcquisitionTicket<'_>, ClockRefusal> {
        let (ticket, strict) = self.capture();
        self.decide(None, strict)?;
        Ok(ticket)
    }

    /// Capture before the manager resolves this UUID through any awaited read.
    /// Unknown target evidence is retained, never silently called NoPeers.
    #[cfg(feature = "hiqlite-store")]
    pub fn capture_removal_node(
        &self,
        node_id: &str,
    ) -> Result<ClockRemovalCapture<'_>, ClockRefusal> {
        if node_id.is_empty() || node_id.len() > 256 {
            return Err(ClockRefusal::Unknown);
        }
        self.capture_removal(RemovalTarget::Node(node_id.to_owned()))
    }

    /// Receiver-local capture; the untrusted requested id grants no exclusion.
    #[cfg(feature = "hiqlite-store")]
    pub fn capture_removal_raft(
        &self,
        raft_id: u64,
    ) -> Result<ClockRemovalCapture<'_>, ClockRefusal> {
        self.capture_removal(RemovalTarget::Raft(raft_id))
    }

    #[cfg(feature = "hiqlite-store")]
    fn capture_removal(
        &self,
        target: RemovalTarget,
    ) -> Result<ClockRemovalCapture<'_>, ClockRefusal> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.refresh_membership(&mut inner);
        let generation = inner.snapshot.clock_generation;
        let reading = WallReading::take(wall_ms);
        let decision = Self::continuity(&mut inner, reading);
        let membership = inner.membership.clone();
        let directory = inner.peer_directory.clone();
        let strict = (|| {
            if decision.clock_generation != generation {
                return Err(ClockRefusal::LocalDiscontinuity);
            }
            let membership = membership.as_ref().ok_or(ClockRefusal::Unknown)?;
            directory.as_ref().ok_or(ClockRefusal::Unknown)?;
            if !inner.roster_proved
                || membership.members.len() > 64
                || !membership.members.contains(&membership.local_node)
                || inner.snapshot.peers.len() != membership.members.len().saturating_sub(1)
            {
                return Err(ClockRefusal::Unknown);
            }
            Ok(())
        })();
        // Uncounted: the counted consumer boundary is `admit_fenced_removal`.
        self.decide(None, strict)?;
        let reachability_stable = inner.last_discontinuity.is_none_or(|changed| {
            reading
                .before
                .checked_duration_since(changed)
                .is_some_and(|age| age >= REMOVAL_REACHABILITY_STABILIZATION)
        });
        Ok(ClockRemovalCapture {
            guard: self,
            decision,
            admission_generation: inner.admission_generation,
            membership,
            peers: inner.snapshot.peers.clone(),
            directory,
            target,
            captured_at: reading.before,
            reachability_stable,
        })
    }

    /// While enforcement is off this always admits (uncounted).
    #[cfg(feature = "hiqlite-store")]
    pub(crate) fn revalidate_removal_capture(
        &self,
        captured: &ClockRemovalCapture<'_>,
    ) -> Result<(), ClockRefusal> {
        self.decide(None, self.revalidate_removal_capture_strict(captured))
    }

    #[cfg(feature = "hiqlite-store")]
    fn revalidate_removal_capture_strict(
        &self,
        captured: &ClockRemovalCapture<'_>,
    ) -> Result<(), ClockRefusal> {
        if !std::ptr::eq(self, captured.guard) {
            return Err(ClockRefusal::GenerationChanged);
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.refresh_membership(&mut inner);
        let reading = WallReading::take(wall_ms);
        let current = Self::continuity(&mut inner, reading);
        if current.clock_generation != captured.decision.clock_generation {
            return Err(ClockRefusal::LocalDiscontinuity);
        }
        if inner.admission_generation != captured.admission_generation
            || captured.membership.is_none()
            || captured.directory.is_none()
            || inner.membership != captured.membership
            || inner.peer_directory != captured.directory
        {
            return Err(ClockRefusal::GenerationChanged);
        }
        if !inner.roster_proved
            || !reading
                .after
                .checked_duration_since(captured.captured_at)
                .is_some_and(|age| age <= CLOCK_OBSERVATION_MAX_AGE)
        {
            return Err(ClockRefusal::Unknown);
        }
        Ok(())
    }

    /// Final local redemption of an original observation and actual fenced
    /// target. Called only before a new proposal, never for its reconciliation.
    #[cfg(feature = "hiqlite-store")]
    pub(super) fn admit_fenced_removal(
        &self,
        captured: &ClockRemovalCapture<'_>,
        fence: &super::membership::AppliedRemovalFence,
    ) -> Result<(), ClockRefusal> {
        let reference = fence.reference();
        // Target identity is not clock evidence: a fence for another target
        // is never redeemable, enforced or not.
        if !captured.matches_target(&reference.target_node_id, reference.target_raft_id) {
            return Err(ClockRefusal::GenerationChanged);
        }
        let result = (|| {
            self.revalidate_removal_capture_strict(captured)?;
            if captured.remaining_removal_budget().is_none() {
                return Err(ClockRefusal::Unknown);
            }
            let membership = captured
                .membership
                .as_ref()
                .ok_or(ClockRefusal::GenerationChanged)?;
            if !membership.members.contains(&reference.target_raft_id)
                || (reference.target_raft_id != membership.local_node
                    && !captured.peers.contains_key(&reference.target_node_id))
            {
                return Err(ClockRefusal::GenerationChanged);
            }
            if fence.relies_on_wall_reachability() && !captured.permits_wall_reachability() {
                return Err(ClockRefusal::LocalDiscontinuity);
            }
            let now = Instant::now();
            for (node_id, observation) in &captured.peers {
                if node_id == &reference.target_node_id {
                    continue;
                }
                // The voters-only rule (`recompute`): a surviving learner
                // holds no vote, so neither its absence nor its measured
                // bound refuses removing another member. Its bound still
                // gates the routes it owns and its own promotion. An
                // unrelated VOTER, unobserved or over the bound, is never
                // excused.
                if Self::is_learner_peer(
                    captured.membership.as_ref(),
                    captured.directory.as_ref(),
                    node_id,
                ) {
                    continue;
                }
                let fresh = match observation {
                    PeerClockOffset::Bounded { observed_at, .. } => now
                        .checked_duration_since(*observed_at)
                        .is_some_and(|age| age <= CLOCK_OBSERVATION_MAX_AGE),
                    PeerClockOffset::Unknown => false,
                };
                let Some(upper) = Self::upper_bound(observation).filter(|_| fresh) else {
                    return Err(ClockRefusal::Unknown);
                };
                if upper > CLOCK_OFFSET_REFUSAL_MS * 1_000 {
                    return Err(ClockRefusal::Offset);
                }
            }
            Ok(())
        })();
        self.decide(Some(ClockDecision::MembershipChange), result)
    }

    /// Whether this original capture may use a wall-age `last_seen_at`
    /// comparison as authoritative-unreachable target evidence. Inside the
    /// post-step stabilization window the strict answer is
    /// `LocalDiscontinuity`; while enforcement is off it admits, exactly as
    /// every other consumer does. Uncounted: the counted boundary is
    /// `admit_fenced_removal`, which re-checks this same fact, so an advisory
    /// admission is counted there once rather than once per poll.
    #[cfg(feature = "hiqlite-store")]
    pub(crate) fn admit_wall_reachability(
        &self,
        captured: &ClockRemovalCapture<'_>,
    ) -> Result<(), ClockRefusal> {
        self.decide(None, Self::wall_reachability_strict(captured))
    }

    /// Counted final refusal for an original removal budget that ended while
    /// the only available target evidence was a wall-age comparison the
    /// capture may not use. Admits and counts nothing, advisory or not, if
    /// enforcement was turned off meanwhile or the capture is stable: the
    /// operation then fails as the plain deadline it is, and an advisory
    /// refusal for it would count a decision nobody admitted.
    #[cfg(feature = "hiqlite-store")]
    pub(crate) fn refuse_unstable_wall_reachability(
        &self,
        captured: &ClockRemovalCapture<'_>,
    ) -> Result<(), ClockRefusal> {
        match Self::wall_reachability_strict(captured) {
            Err(cause) if self.is_enforced() => {
                self.refusals[ClockDecision::MembershipChange.index()][cause.index()]
                    .fetch_add(1, Ordering::Relaxed);
                Err(cause)
            }
            _ => Ok(()),
        }
    }

    #[cfg(feature = "hiqlite-store")]
    fn wall_reachability_strict(captured: &ClockRemovalCapture<'_>) -> Result<(), ClockRefusal> {
        if captured.permits_wall_reachability() {
            Ok(())
        } else {
            Err(ClockRefusal::LocalDiscontinuity)
        }
    }

    /// Close both generation races after awaited preparation. This is a local
    /// synchronous check only; it cannot establish whether a submitted CAS won.
    /// While enforcement is off this always admits (uncounted).
    pub fn revalidate(&self, ticket: &ClockAcquisitionTicket<'_>) -> Result<(), ClockRefusal> {
        self.decide(None, self.revalidate_strict(ticket))
    }

    /// Decision-relevant evidence only: the exact guard, unchanged local
    /// continuity, unchanged admission generation, and the CURRENT policy.
    /// A completed measurement round alone never invalidates the ticket.
    fn revalidate_strict(&self, ticket: &ClockAcquisitionTicket<'_>) -> Result<(), ClockRefusal> {
        self.revalidate_strict_with(ticket, |_| Ok(()))
    }

    /// `revalidate_strict` plus a decision-specific check read under the SAME
    /// serialized state, so the two cannot describe different generations.
    fn revalidate_strict_with(
        &self,
        ticket: &ClockAcquisitionTicket<'_>,
        also: impl FnOnce(&ClockInner) -> Result<(), ClockRefusal>,
    ) -> Result<(), ClockRefusal> {
        if !std::ptr::eq(self, ticket.guard) {
            return Err(ClockRefusal::GenerationChanged);
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.refresh_membership(&mut inner);
        let current = Self::continuity(&mut inner, WallReading::take(wall_ms));
        if current.clock_generation != ticket.decision.clock_generation {
            return Err(ClockRefusal::LocalDiscontinuity);
        }
        if inner.admission_generation != ticket.admission_generation {
            return Err(ClockRefusal::GenerationChanged);
        }
        Self::acquisition_policy(&inner)?;
        also(&inner)
    }

    /// Local revalidation for a continuous deadline already admitted: local
    /// wall/monotonic continuity under the lock and an unchanged clock
    /// generation, plus a check read under the SAME serialized state. No
    /// admission-generation compare, no acquisition policy and no membership
    /// refresh: this runs under the resource ledger lock, and the membership
    /// watch must never be entered from there.
    fn revalidate_local_with(
        &self,
        decision: ClockDecisionTicket,
        also: impl FnOnce(&ClockInner) -> Result<(), ClockRefusal>,
    ) -> Result<(), ClockRefusal> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = Self::continuity(&mut inner, WallReading::take(wall_ms));
        if current.clock_generation != decision.clock_generation {
            return Err(ClockRefusal::LocalDiscontinuity);
        }
        also(&inner)
    }

    /// A learner's clock is excused from coverage only while it holds no
    /// vote. Promotion makes it a voter, so the promoted node itself must
    /// have a fresh bounded observation (or be this node, whose continuity
    /// the ticket already proves). An unmapped target is Unknown.
    fn promotion_target_policy(inner: &ClockInner, target_raft: u64) -> Result<(), ClockRefusal> {
        let membership = inner.membership.as_ref().ok_or(ClockRefusal::Unknown)?;
        if target_raft == membership.local_node {
            return Ok(());
        }
        let directory = inner.peer_directory.as_ref().ok_or(ClockRefusal::Unknown)?;
        let (node_id, _) = directory
            .iter()
            .find(|(_, (raft_id, _))| *raft_id == target_raft)
            .ok_or(ClockRefusal::Unknown)?;
        // `continuity` has already expired stale samples to Unknown.
        let upper = inner
            .snapshot
            .peers
            .get(node_id)
            .and_then(Self::upper_bound)
            .ok_or(ClockRefusal::Unknown)?;
        if upper > CLOCK_OFFSET_REFUSAL_MS * 1_000 {
            return Err(ClockRefusal::Offset);
        }
        Ok(())
    }

    /// `admit_for(MembershipChange, ..)` for promoting one learner to voter:
    /// the ordinary policy plus a bounded observation of that learner, read
    /// under one lock. Same original-refusal and advisory semantics.
    pub fn admit_promotion_for<'guard>(
        &'guard self,
        target_raft: u64,
        prepared: Result<ClockAcquisitionTicket<'guard>, ClockRefusal>,
    ) -> Result<ClockAcquisitionTicket<'guard>, ClockRefusal> {
        let strict = match &prepared {
            Ok(ticket) => self.revalidate_strict_with(ticket, |inner| {
                Self::promotion_target_policy(inner, target_raft)
            }),
            Err(cause) => Err(*cause),
        };
        self.admit_decided(ClockDecision::MembershipChange, prepared, strict)
    }

    /// Re-check before submitting a promotion, counting a real refusal.
    /// One promotion attempt counts at most one ADVISORY refusal: the ticket
    /// remembers that its admission (or an earlier re-check) already counted
    /// one, so the attempt's later re-checks admit without counting again.
    /// An enforced refusal is always counted; it ends the attempt.
    pub fn revalidate_promotion_for(
        &self,
        target_raft: u64,
        ticket: &mut ClockAcquisitionTicket<'_>,
    ) -> Result<(), ClockRefusal> {
        let strict = self.revalidate_strict_with(ticket, |inner| {
            Self::promotion_target_policy(inner, target_raft)
        });
        if strict.is_err() && ticket.advisory_counted && !self.is_enforced() {
            return Ok(());
        }
        let refused = strict.is_err();
        let result = self.decide(Some(ClockDecision::MembershipChange), strict);
        ticket.advisory_counted |= refused;
        result
    }

    /// Actual consumer entry only; pure policy inspection remains uncounted.
    /// Consume a proof captured before awaited identity/preflight reads. An
    /// idempotent already-committed operation can discard that pure result;
    /// new authority must not replace an original refusal with a fresh proof.
    /// While enforcement is off an originally refused capture is replaced by
    /// a current ticket (counted as an advisory refusal), as if unguarded.
    pub fn admit_for<'guard>(
        &'guard self,
        decision: ClockDecision,
        prepared: Result<ClockAcquisitionTicket<'guard>, ClockRefusal>,
    ) -> Result<ClockAcquisitionTicket<'guard>, ClockRefusal> {
        let strict = match &prepared {
            Ok(ticket) => self.revalidate_strict(ticket),
            Err(cause) => Err(*cause),
        };
        self.admit_decided(decision, prepared, strict)
    }

    fn admit_decided<'guard>(
        &'guard self,
        decision: ClockDecision,
        prepared: Result<ClockAcquisitionTicket<'guard>, ClockRefusal>,
        strict: Result<(), ClockRefusal>,
    ) -> Result<ClockAcquisitionTicket<'guard>, ClockRefusal> {
        let admitted = strict.is_ok();
        self.decide(Some(decision), strict)?;
        match prepared {
            Ok(ticket) if admitted => Ok(ticket),
            // Advisory admission: bind the operation to current generations
            // so one stale capture is not re-counted at every later check,
            // and remember that this attempt's advisory refusal is counted.
            _ => Ok(ClockAcquisitionTicket {
                advisory_counted: true,
                ..self.capture().0
            }),
        }
    }

    /// Actual consumer entry only; pure policy inspection remains uncounted.
    pub fn acquire_for(
        &self,
        decision: ClockDecision,
    ) -> Result<ClockAcquisitionTicket<'_>, ClockRefusal> {
        let (ticket, strict) = self.capture();
        self.decide(Some(decision), strict)?;
        Ok(ticket)
    }

    pub fn acquire_owned_for(
        self: &Arc<Self>,
        consumer: ClockDecision,
    ) -> Result<OwnedClockAcquisitionTicket, ClockRefusal> {
        let ticket = self.acquire_for(consumer)?;
        Ok(OwnedClockAcquisitionTicket {
            guard: Arc::clone(self),
            decision: ticket.decision,
            admission_generation: ticket.admission_generation,
            consumer,
            owner: None,
        })
    }

    /// `acquire_owned_for` for a decision that spends one node's lease
    /// (takeover of a route that `owner_node_id` holds). Besides the ordinary
    /// policy, the owner itself must be bounded: see [`Self::owner_policy`].
    /// The owner is re-checked by every `revalidate` of the returned ticket.
    pub fn acquire_owned_for_owner(
        self: &Arc<Self>,
        consumer: ClockDecision,
        owner_node_id: &str,
    ) -> Result<OwnedClockAcquisitionTicket, ClockRefusal> {
        let (ticket, strict) = self.capture_with(|inner| Self::owner_policy(inner, owner_node_id));
        self.decide(Some(consumer), strict)?;
        Ok(OwnedClockAcquisitionTicket {
            guard: Arc::clone(self),
            decision: ticket.decision,
            admission_generation: ticket.admission_generation,
            consumer,
            owner: Some(owner_node_id.to_owned()),
        })
    }

    /// Per-route owner check for a decision already admitted as a whole (the
    /// expiry scan's page): may this caller spend the lease `owner_node_id`
    /// holds? Reads the CURRENT evidence, so a membership change or an owner
    /// that has since gone unobserved refuses. Counted per call under
    /// `decision`; advisory mode admits and counts, exactly like the page.
    pub fn admit_owner_for(
        &self,
        decision: ClockDecision,
        ticket: &ClockAcquisitionTicket<'_>,
        owner_node_id: &str,
    ) -> Result<(), ClockRefusal> {
        let strict = if std::ptr::eq(self, ticket.guard) {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.refresh_membership(&mut inner);
            Self::expire(&mut inner, Instant::now());
            Self::recompute(&mut inner);
            Self::owner_policy(&inner, owner_node_id)
        } else {
            Err(ClockRefusal::GenerationChanged)
        };
        self.decide(Some(decision), strict)
    }

    /// A lease's expiry was written by its owner's clock, so a decision that
    /// spends it (takeover, the expiry scan) needs the OWNER bounded, not just
    /// coverage. Coverage excuses an unobserved learner because it holds no
    /// vote, but a learner owns delegated media sessions: an unobserved (or
    /// out-of-bound) owner is never contested, until it is measured within
    /// the bound or leaves the committed roster. An owner absent from the
    /// proved roster is this node or not a member of the membership this node
    /// applied (a removed node, whose renewals the removal fence refuses).
    /// An unproved roster refuses: absence then proves nothing.
    fn owner_policy(inner: &ClockInner, owner_node_id: &str) -> Result<(), ClockRefusal> {
        if !inner.roster_proved {
            return Err(ClockRefusal::Unknown);
        }
        let Some(observation) = inner.snapshot.peers.get(owner_node_id) else {
            return Ok(());
        };
        match Self::upper_bound(observation) {
            None => Err(ClockRefusal::Unknown),
            Some(upper) if upper > CLOCK_OFFSET_REFUSAL_MS * 1_000 => Err(ClockRefusal::Offset),
            Some(_) => Ok(()),
        }
    }

    /// Preserve the original caller time across awaits, counting only a real
    /// refusal to submit. Never use this to abandon a commit-unknown proposal.
    pub fn revalidate_for(
        &self,
        decision: ClockDecision,
        ticket: &ClockAcquisitionTicket<'_>,
    ) -> Result<(), ClockRefusal> {
        self.decide(Some(decision), self.revalidate_strict(ticket))
    }

    fn acquisition_policy(inner: &ClockInner) -> Result<(), ClockRefusal> {
        match inner.snapshot.state {
            ClusterClockState::NoPeers if inner.roster_proved => Ok(()),
            ClusterClockState::Bounded { worst_abs_upper_us }
                if worst_abs_upper_us <= CLOCK_OFFSET_REFUSAL_MS * 1_000 =>
            {
                Ok(())
            }
            ClusterClockState::Bounded { .. } => Err(ClockRefusal::Offset),
            _ => Err(ClockRefusal::Unknown),
        }
    }

    fn continuity(inner: &mut ClockInner, reading: WallReading) -> ClockDecisionTicket {
        let after = reading.after;
        let valid = inner
            .anchor
            .is_some_and(|anchor| anchor.continues_to(&reading));
        if !valid {
            inner.last_discontinuity = Some(after);
            inner.snapshot.clock_generation += 1;
            inner.snapshot.state_generation += 1;
            inner.admission_generation += 1;
            inner.snapshot.discontinuities += 1;
            for peer in inner.snapshot.peers.values_mut() {
                *peer = PeerClockOffset::Unknown;
            }
            inner.roster_proved = false;
            inner.roster_observed_at = None;
            inner.snapshot.readiness = ClockReadiness::default();
            inner.anchor = reading.anchor();
        }
        Self::expire(inner, after);
        Self::recompute(inner);
        ClockDecisionTicket {
            clock_generation: inner.snapshot.clock_generation,
            state_generation: inner.snapshot.state_generation,
            now_ms: reading.wall_ms.unwrap_or_default(),
        }
    }

    fn expire(inner: &mut ClockInner, now: Instant) {
        let mut changed = false;
        if !inner.standalone
            && inner.roster_proved
            && !inner.roster_observed_at.is_some_and(|observed| {
                now.checked_duration_since(observed)
                    .is_some_and(|age| age <= CLOCK_OBSERVATION_MAX_AGE)
            })
        {
            inner.roster_proved = false;
            changed = true;
        }
        for peer in inner.snapshot.peers.values_mut() {
            if matches!(peer, PeerClockOffset::Bounded { observed_at, .. } if !now.checked_duration_since(*observed_at).is_some_and(|age| age <= CLOCK_OBSERVATION_MAX_AGE))
            {
                *peer = PeerClockOffset::Unknown;
                changed = true;
            }
        }
        if changed {
            inner.snapshot.state_generation += 1;
            inner.snapshot.readiness = ClockReadiness::default();
        }
    }

    /// A committed non-voting learner: its exact applied-directory Raft id is
    /// a member and not a voter. Without an exact peer directory bound to the
    /// applied membership watch the role cannot be proved, so every peer is
    /// treated as a voter and fails closed.
    fn is_learner_peer(
        membership: Option<&ClockMembershipIdentity>,
        directory: Option<&BTreeMap<String, (u64, String)>>,
        node_id: &str,
    ) -> bool {
        let (Some(membership), Some(directory)) = (membership, directory) else {
            return false;
        };
        directory.get(node_id).is_some_and(|(raft_id, _)| {
            membership.members.contains(raft_id) && !membership.voters.contains(raft_id)
        })
    }

    /// `|offset| + uncertainty` of a usable observation; None is Unknown.
    fn upper_bound(observation: &PeerClockOffset) -> Option<i64> {
        match observation {
            PeerClockOffset::Unknown => None,
            PeerClockOffset::Bounded {
                offset_us,
                uncertainty_us,
                ..
            } => offset_us
                .checked_abs()
                .and_then(|value| value.checked_add(*uncertainty_us))
                .filter(|_| *uncertainty_us >= 0),
        }
    }

    fn recompute(inner: &mut ClockInner) {
        let mut unknown = 0;
        let mut unobserved_learners = 0;
        let mut worst = 0;
        for (node_id, peer) in &inner.snapshot.peers {
            let learner = Self::is_learner_peer(
                inner.membership.as_ref(),
                inner.peer_directory.as_ref(),
                node_id,
            );
            match Self::upper_bound(peer) {
                // A learner holds no vote, so neither its absence nor its
                // bound is cluster-wide: its bound gates only the routes it
                // owns (`owner_policy`) and its own promotion
                // (`promotion_target_policy`). Counting it here let one
                // stepped learner refuse every voter's expiry scan.
                Some(_) if learner => {}
                Some(value) => worst = worst.max(value),
                None if learner => unobserved_learners += 1,
                None => unknown += 1,
            }
        }
        inner.snapshot.unobserved_learners = unobserved_learners;
        inner.snapshot.state = if !inner.roster_proved || unknown > 0 {
            ClusterClockState::Incomplete {
                unknown_peers: unknown.max(usize::from(!inner.roster_proved)),
                worst_abs_upper_us: worst,
            }
        } else if inner.snapshot.peers.is_empty() {
            ClusterClockState::NoPeers
        } else {
            ClusterClockState::Bounded {
                worst_abs_upper_us: worst,
            }
        };
    }

    /// Install the exact committed roster before starting fanout. New members are Unknown.
    pub fn roster(&self, peers: &[String]) -> ClockDecisionTicket {
        self.roster_for_membership(peers, None).unwrap_or_else(|_| {
            self.roster_failed();
            self.ticket()
        })
    }

    /// UUID mapping must have been resolved against this exact applied watch
    /// entry, including an after-await comparison by the membership adapter.
    pub fn roster_for_membership(
        &self,
        peers: &[String],
        membership: Option<&ClockMembershipIdentity>,
    ) -> Result<ClockDecisionTicket, ClockRefusal> {
        self.roster_with_directory(peers, membership, None)
    }

    /// Bind a complete measured round to the exact applied peer directory.
    /// A changed address/UUID/Raft mapping discards old samples, not their age.
    pub fn roster_for_peer_directory(
        &self,
        roster: &super::membership_types::ClockPeerRoster,
    ) -> Result<ClockDecisionTicket, ClockRefusal> {
        let directory = Self::peer_directory(roster).inspect_err(|_| self.roster_failed())?;
        let peers: Vec<_> = directory.keys().cloned().collect();
        self.roster_with_directory(&peers, roster.membership.as_ref(), Some(directory))
    }

    fn peer_directory(
        roster: &super::membership_types::ClockPeerRoster,
    ) -> Result<BTreeMap<String, (u64, String)>, ClockRefusal> {
        let membership = roster.membership.as_ref().ok_or(ClockRefusal::Unknown)?;
        if membership.members.len() > 64
            || !membership.members.contains(&membership.local_node)
            || roster.peers.len() != membership.members.len().saturating_sub(1)
        {
            return Err(ClockRefusal::Unknown);
        }
        let mut directory = BTreeMap::new();
        let mut raft_ids = BTreeSet::new();
        for peer in &roster.peers {
            let origin = peer
                .http_base
                .as_deref()
                .filter(|value| value.len() <= 2048)
                .and_then(super::membership_types::normalize_internal_http_base)
                .ok_or(ClockRefusal::Unknown)?;
            if peer.node_id.len() != 36
                || uuid::Uuid::parse_str(&peer.node_id)
                    .ok()
                    .is_none_or(|id| id.to_string() != peer.node_id)
                || peer.raft_id == membership.local_node
                || !membership.members.contains(&peer.raft_id)
                || !raft_ids.insert(peer.raft_id)
                || directory
                    .insert(peer.node_id.clone(), (peer.raft_id, origin))
                    .is_some()
            {
                return Err(ClockRefusal::Unknown);
            }
        }
        Ok(directory)
    }

    #[cfg(feature = "hiqlite-store")]
    pub(crate) fn revalidate_removal_directory(
        &self,
        captured: &ClockRemovalCapture<'_>,
        roster: &super::membership_types::ClockPeerRoster,
        target_node: &str,
        target_raft: u64,
        local_node: &str,
    ) -> Result<(), ClockRefusal> {
        let strict = (|| {
            let (Some(membership), Some(directory)) =
                (captured.membership.as_ref(), captured.directory.as_ref())
            else {
                return Err(ClockRefusal::GenerationChanged);
            };
            if roster.membership.as_ref() != Some(membership)
                || Self::peer_directory(roster)? != *directory
                || if target_raft == membership.local_node {
                    target_node != local_node
                } else {
                    directory.get(target_node).map(|entry| entry.0) != Some(target_raft)
                }
            {
                return Err(ClockRefusal::GenerationChanged);
            }
            self.revalidate_removal_capture_strict(captured)
        })();
        self.decide(None, strict)
    }

    fn roster_with_directory(
        &self,
        peers: &[String],
        membership: Option<&ClockMembershipIdentity>,
        directory: Option<BTreeMap<String, (u64, String)>>,
    ) -> Result<ClockDecisionTicket, ClockRefusal> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.refresh_membership(&mut inner);
        let ticket = Self::continuity(&mut inner, WallReading::take(wall_ms));
        if self.membership_source.is_some()
            && (inner.membership.is_none() || membership != inner.membership.as_ref())
        {
            // A caller cannot prove coverage with a bare empty UUID directory
            // or refresh evidence for an older membership after an ABA change.
            return Err(ClockRefusal::GenerationChanged);
        }
        if self.membership_source.is_some()
            && membership.is_some_and(|identity| {
                !identity.members.contains(&identity.local_node)
                    || !identity.voters.is_subset(&identity.members)
                    || peers.len() != identity.members.len().saturating_sub(1)
            })
        {
            return Err(ClockRefusal::Unknown);
        }
        let directory_changed = inner.peer_directory != directory;
        let changed = !inner.roster_proved
            || directory_changed
            || inner.snapshot.peers.keys().ne(peers.iter());
        if changed {
            if directory_changed {
                inner.snapshot.peers.clear();
            }
            inner.peer_directory = directory;
            inner.snapshot.peers.retain(|id, _| peers.contains(id));
            for id in peers {
                inner
                    .snapshot
                    .peers
                    .entry(id.clone())
                    .or_insert(PeerClockOffset::Unknown);
            }
            inner.roster_proved = true;
            inner.snapshot.state_generation += 1;
            inner.admission_generation += 1;
            inner.snapshot.readiness = ClockReadiness::default();
        }
        inner.roster_observed_at = Some(Instant::now());
        Self::recompute(&mut inner);
        Ok(ClockDecisionTicket {
            state_generation: inner.snapshot.state_generation,
            ..ticket
        })
    }

    /// A round publishes atomically only if continuity and roster remained identical.
    pub fn publish(
        &self,
        ticket: ClockDecisionTicket,
        peers: BTreeMap<String, PeerClockOffset>,
    ) -> bool {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.refresh_membership(&mut inner);
        let current = Self::continuity(&mut inner, WallReading::take(wall_ms));
        if !inner.roster_proved
            || current.clock_generation != ticket.clock_generation
            || current.state_generation != ticket.state_generation
            || inner.snapshot.clock_generation != ticket.clock_generation
            || inner.snapshot.state_generation != ticket.state_generation
        {
            // An obsolete round has no authority to invalidate newer evidence.
            return false;
        }
        if inner.snapshot.peers.keys().ne(peers.keys()) {
            // A failed current round must invalidate proofs before releasing the lock.
            inner.roster_proved = false;
            inner.roster_observed_at = None;
            for peer in inner.snapshot.peers.values_mut() {
                *peer = PeerClockOffset::Unknown;
            }
            inner.snapshot.state_generation += 1;
            inner.admission_generation += 1;
            inner.snapshot.unknown_rounds += 1;
            inner.snapshot.readiness = ClockReadiness::default();
            Self::recompute(&mut inner);
            return false;
        }
        let failed = peers
            .values()
            .any(|peer| matches!(peer, PeerClockOffset::Unknown));
        inner.snapshot.peers = peers;
        if failed {
            inner.snapshot.unknown_rounds += 1;
        }
        // Every completed round advances the measurement generation. It does
        // not touch the admission generation: a ticket is re-checked against
        // the current policy, so a newly failed peer still refuses (enforced).
        inner.snapshot.state_generation += 1;
        Self::expire(&mut inner, Instant::now());
        Self::recompute(&mut inner);
        inner.snapshot.readiness.consecutive_violating_rounds = match inner.snapshot.state {
            ClusterClockState::Bounded { worst_abs_upper_us }
                if worst_abs_upper_us > CLOCK_OFFSET_REFUSAL_MS * 1_000 =>
            {
                inner
                    .snapshot
                    .readiness
                    .consecutive_violating_rounds
                    .saturating_add(1)
                    .min(2)
            }
            _ => 0,
        };
        true
    }

    pub fn roster_failed(&self) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.roster_proved = false;
        inner.roster_observed_at = None;
        inner.peer_directory = None;
        inner.snapshot.readiness = ClockReadiness::default();
        for peer in inner.snapshot.peers.values_mut() {
            *peer = PeerClockOffset::Unknown;
        }
        inner.snapshot.state_generation += 1;
        inner.admission_generation += 1;
        inner.snapshot.unknown_rounds += 1;
        Self::recompute(&mut inner);
    }

    #[must_use]
    pub fn snapshot(&self) -> ClockSnapshot {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.refresh_membership(&mut inner);
        Self::expire(&mut inner, Instant::now());
        Self::recompute(&mut inner);
        inner.snapshot.clone()
    }

    /// Shift the fixed continuity anchor so the next serialized read observes
    /// a local wall-clock step, as the in-module fixtures do directly.
    #[cfg(all(test, feature = "hiqlite-store"))]
    pub(crate) fn simulate_wall_step_for_test(&self, step_ms: i64) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(anchor) = inner.anchor.as_mut() {
            anchor.wall_ms += step_ms;
        }
    }

    #[cfg(feature = "hiqlite-store")]
    pub(crate) fn record_authority_read(&self) {
        self.authority_reads.fetch_add(1, Ordering::Relaxed);
    }

    /// Passive scrape: no continuity sampling or Store/network IO. At most
    /// an in-process Raft watch read invalidates obsolete membership coverage.
    #[must_use]
    pub fn prometheus(&self) -> String {
        let snapshot = self.snapshot();
        let mut out = String::from("# HELP plurx_cluster_clock_observation_state Per-peer offset observation state.\n# TYPE plurx_cluster_clock_observation_state gauge\n# HELP plurx_cluster_clock_offset_seconds Measured clock offset to a committed peer.\n# TYPE plurx_cluster_clock_offset_seconds gauge\n# HELP plurx_cluster_clock_offset_uncertainty_seconds Filtered network half-delay plus quantization.\n# TYPE plurx_cluster_clock_offset_uncertainty_seconds gauge\n");
        for (id, observation) in &snapshot.peers {
            let peer = id
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n");
            let bounded = matches!(observation, PeerClockOffset::Bounded { .. });
            out.push_str(&format!("plurx_cluster_clock_observation_state{{peer=\"{peer}\",state=\"bounded\"}} {}\nplurx_cluster_clock_observation_state{{peer=\"{peer}\",state=\"unknown\"}} {}\n", u8::from(bounded), u8::from(!bounded)));
            if let PeerClockOffset::Bounded {
                offset_us,
                uncertainty_us,
                ..
            } = observation
            {
                out.push_str(&format!("plurx_cluster_clock_offset_seconds{{peer=\"{peer}\"}} {}\nplurx_cluster_clock_offset_uncertainty_seconds{{peer=\"{peer}\"}} {}\n", *offset_us as f64 / 1_000_000.0, *uncertainty_us as f64 / 1_000_000.0));
            }
        }
        out.push_str(&format!("# HELP plurx_cluster_clock_unobserved_learners Committed non-voting learners with no usable observation; reported, not required for coverage.\n# TYPE plurx_cluster_clock_unobserved_learners gauge\nplurx_cluster_clock_unobserved_learners {}\n", snapshot.unobserved_learners));
        out.push_str(&format!("# HELP plurx_cluster_clock_discontinuities_total Local wall/monotonic discontinuities observed.\n# TYPE plurx_cluster_clock_discontinuities_total counter\nplurx_cluster_clock_discontinuities_total {}\n# HELP plurx_cluster_clock_unknown_rounds_total Completed failed or incomplete observation rounds.\n# TYPE plurx_cluster_clock_unknown_rounds_total counter\nplurx_cluster_clock_unknown_rounds_total {}\n# HELP plurx_cluster_clock_authority_reads_total Consistent authority reads attributable to inbound clock requests.\n# TYPE plurx_cluster_clock_authority_reads_total counter\nplurx_cluster_clock_authority_reads_total {}\n# HELP plurx_cluster_clock_refusals_total Decisions refused because the clock could not be bounded (measurement-only emits zero).\n# TYPE plurx_cluster_clock_refusals_total counter\n", snapshot.discontinuities, snapshot.unknown_rounds, self.authority_reads.load(Ordering::Relaxed)));
        for decision in ClockDecision::ALL {
            for cause in ClockRefusal::ALL {
                let count = self.refusals[decision.index()][cause.index()].load(Ordering::Relaxed);
                let decision = decision.label();
                let cause = cause.label();
                out.push_str(&format!("plurx_cluster_clock_refusals_total{{decision=\"{decision}\",cause=\"{cause}\"}} {count}\n"));
            }
        }
        out.push_str("# HELP plurx_cluster_clock_advisory_refusals_total Decisions that enforcement would have refused while it was off (admitted anyway).\n# TYPE plurx_cluster_clock_advisory_refusals_total counter\n");
        for decision in ClockDecision::ALL {
            for cause in ClockRefusal::ALL {
                let count =
                    self.advisory_refusals[decision.index()][cause.index()].load(Ordering::Relaxed);
                let decision = decision.label();
                let cause = cause.label();
                out.push_str(&format!("plurx_cluster_clock_advisory_refusals_total{{decision=\"{decision}\",cause=\"{cause}\"}} {count}\n"));
            }
        }
        out.push_str("# HELP plurx_cluster_clock_continuous_refusals_total Continuous create deadlines refused, by seam: grant (strict cluster policy when a grant is derived or accepted) or entry (local evidence at source/native entry).\n# TYPE plurx_cluster_clock_continuous_refusals_total counter\n");
        for seam in ContinuousSeam::ALL {
            for cause in ClockRefusal::ALL {
                let count =
                    self.continuous_refusals[seam.index()][cause.index()].load(Ordering::Relaxed);
                let seam = seam.label();
                let cause = cause.label();
                out.push_str(&format!("plurx_cluster_clock_continuous_refusals_total{{seam=\"{seam}\",cause=\"{cause}\"}} {count}\n"));
            }
        }
        out.push_str(&format!("# HELP plurx_cluster_clock_enforced Whether the cluster clock guard refuses decisions (1) or is advisory only (0).\n# TYPE plurx_cluster_clock_enforced gauge\nplurx_cluster_clock_enforced {}\n", u8::from(self.is_enforced())));
        out
    }
}
