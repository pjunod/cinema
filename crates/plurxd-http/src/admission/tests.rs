//! Capacity tests that exercise the daemon's real encoder and worker leases.
use super::*;

fn cpu_role(cpu_threads: usize) -> TranscodeResourceEstimate {
    TranscodeResourceEstimate {
        hardware_slot: false,
        cpu_threads,
        decoder_threads: None,
    }
}

fn mixed(cpu_threads: usize) -> TranscodeResourceEstimate {
    TranscodeResourceEstimate {
        hardware_slot: true,
        cpu_threads,
        decoder_threads: None,
    }
}

#[test]
fn retained_admission_reuses_worker_capacity_and_expires_after_reap() {
    let admissions = Admissions::new();
    let before = admissions.snapshot();
    let binding = crate::vodencode::RetainedEncodeAdmission::default();
    let first = crate::vodencode::EncodePermit::from(
        admissions
            .try_admit_bundle(2, 4, &mixed(2), Priority::Live)
            .expect("first worker"),
    );
    let parent = binding.bind_for_test(first);
    let worker = parent
        .clone()
        .try_claim_worker_for_test()
        .expect("exclusive worker");
    let duplicate = crate::vodencode::EncodePermit::from(
        admissions
            .try_admit_bundle(2, 4, &mixed(2), Priority::Live)
            .expect("racing admission"),
    );
    assert_eq!(admissions.snapshot().hardware_used, 2);
    let second_parent = binding.bind_for_test(duplicate);
    assert_eq!(admissions.snapshot().hardware_used, 1);
    assert_eq!(admissions.software_in_use(), 2);
    assert!(second_parent.clone().try_claim_worker_for_test().is_none());
    drop(worker);
    let next_worker = binding
        .current_for_test()
        .expect("parents retain delivery entitlement")
        .try_claim_worker_for_test()
        .expect("cold restart uses the same credit");
    drop(parent);
    drop(second_parent);
    assert_eq!(
        admissions.snapshot().hardware_used,
        1,
        "unreaped worker owns capacity"
    );
    assert!(binding
        .current_for_test()
        .expect("worker credit is adoptable")
        .try_claim_worker_for_test()
        .is_none());
    drop(next_worker);
    assert!(
        binding.current_for_test().is_none(),
        "a warm cache owns no permanent capacity"
    );
    assert_eq!(admissions.snapshot(), before);
    let replacement = crate::vodencode::EncodePermit::from(
        admissions
            .try_admit_bundle(2, 4, &mixed(2), Priority::Live)
            .expect("later attachment"),
    );
    let replacement = binding.bind_for_test(replacement);
    assert!(binding.current_for_test().is_some());
    drop(replacement);
    assert!(binding.current_for_test().is_none());
    assert_eq!(admissions.snapshot(), before);
}

#[test]
fn continuous_family_owns_idle_pi_budget_until_the_last_worker_is_reaped() {
    let admissions = Admissions::new();
    let before = admissions.snapshot();
    let roles = [cpu_role(3), cpu_role(2), cpu_role(3)];
    assert!(
        admissions
            .try_admit_bundles_claiming(2, 3, &roles, Priority::Live, None)
            .is_none(),
        "unrelated bounded producer groups still obey the budget"
    );
    let (owner, permits) = admissions
        .try_admit_family(2, 3, &roles, &[None; 3], Priority::Live)
        .expect("one 720p/480p/AAC family may own an idle Pi");
    assert_eq!(
        admissions.software_in_use(),
        8,
        "all pipeline cost remains visible"
    );
    let mut permits = permits
        .into_iter()
        .map(crate::vodencode::EncodePermit::from)
        .collect::<Vec<_>>();
    let audio = permits.pop().expect("shared AAC");
    let worker = audio
        .clone()
        .try_claim_worker_for_test()
        .expect("AAC worker");
    assert!(
        audio.clone().try_claim_worker_for_test().is_none(),
        "one process per role"
    );
    drop(permits);
    assert_eq!(admissions.software_in_use(), 3);
    assert_eq!(audio.family_id_for_test(), Some(owner));
    assert!(
        admissions
            .try_admit_software(8, 1, Priority::Live)
            .is_none(),
        "a higher allowance does not dissolve an existing exclusive owner"
    );
    assert!(admissions.try_acquire(2, Priority::Live).is_none());
    drop(audio);
    assert_eq!(
        admissions.software_in_use(),
        3,
        "an unreaped worker retains its owner"
    );
    assert!(admissions
        .try_admit_software(8, 1, Priority::Live)
        .is_none());
    drop(worker);
    assert_eq!(admissions.snapshot(), before);
    assert!(admissions
        .try_admit_software(3, 1, Priority::Live)
        .is_some());
}

#[test]
fn continuous_family_renews_controlled_video_from_retained_audio_within_its_ceiling() {
    let admissions = Admissions::new();
    let roles = [cpu_role(3), cpu_role(2), cpu_role(3)];
    let (owner, mut permits) = admissions
        .try_admit_family(2, 3, &roles, &[None; 3], Priority::Live)
        .expect("idle family");
    let audio = crate::vodencode::EncodePermit::from(permits.pop().expect("AAC"));
    drop(permits);
    let renewal = [cpu_role(2), cpu_role(3)];
    let retained = [None, Some(audio.retained_resources_for_test())];
    let waiter = admissions.wait_for_slot();
    assert!(
        admissions
            .try_admit_software(3, 1, Priority::Live)
            .is_none(),
        "the queued viewer cannot take an incumbent's exclusive allowance"
    );
    let (renewed_owner, video) = admissions
        .try_admit_family(2, 3, &renewal, &retained, Priority::Speculative)
        .expect("retained AAC lets the incumbent resume while another viewer waits");
    assert_eq!(renewed_owner, owner);
    assert_eq!(video.len(), 1);
    assert_eq!(admissions.software_in_use(), 5);
    let too_large = [cpu_role(4), cpu_role(3)];
    let before = admissions.snapshot();
    assert!(
        admissions
            .try_admit_family(2, 3, &too_large, &retained, Priority::Live)
            .is_none(),
        "retaining AAC cannot mint more than the original eight threads"
    );
    assert!(
        admissions
            .try_admit_family(2, 16, &too_large, &retained, Priority::Live)
            .is_none(),
        "raising policy cannot expand an existing exclusive exception's ceiling"
    );
    assert_eq!(admissions.snapshot(), before);
    drop(video);
    assert!(
        admissions
            .try_admit_software(3, 1, Priority::Live)
            .is_none(),
        "the AAC owner still preserves the presentation's allowance"
    );
    drop(audio);
    let next_viewer = admissions
        .try_admit_software(3, 1, Priority::Live)
        .expect("the waiting viewer progresses after the incumbent ends");
    drop(waiter);
    drop(next_viewer);
    assert_eq!(admissions.software_in_use(), 0);
}

#[test]
fn speculative_family_starts_and_nonexclusive_renewals_yield_to_live_waiters() {
    let admissions = Admissions::new();
    let roles = [cpu_role(1), cpu_role(1)];
    let waiter = admissions.wait_for_slot();
    let before = admissions.snapshot();
    assert!(
        admissions
            .try_admit_family(2, 12, &roles, &[None; 2], Priority::Speculative)
            .is_none(),
        "a new speculative family cannot acquire ahead of a viewer"
    );
    assert_eq!(admissions.snapshot(), before);
    drop(waiter);
    let (_, mut permits) = admissions
        .try_admit_family(2, 12, &roles, &[None; 2], Priority::Live)
        .expect("ordinary-size family");
    let retained = crate::vodencode::EncodePermit::from(permits.pop().expect("retained role"));
    drop(permits);
    let waiter = admissions.wait_for_slot();
    let before = admissions.snapshot();
    assert!(
        admissions
            .try_admit_family(
                2,
                12,
                &roles,
                &[None, Some(retained.retained_resources_for_test())],
                Priority::Speculative
            )
            .is_none(),
        "only an existing exclusive allowance bypasses waiter priority"
    );
    assert_eq!(admissions.snapshot(), before);
    drop(waiter);
    drop(retained);
    assert_eq!(admissions.software_in_use(), 0);
}

#[test]
fn continuous_family_adopts_real_retained_credit_but_refuses_unrelated_usage() {
    let admissions = Admissions::new();
    let audio = crate::vodencode::EncodePermit::from(
        admissions
            .try_admit_bundle(2, 8, &cpu_role(3), Priority::Live)
            .expect("existing AAC"),
    );
    let unrelated = admissions
        .try_admit_software(8, 1, Priority::Live)
        .expect("other viewer");
    let roles = [cpu_role(3), cpu_role(2), cpu_role(3)];
    let retained = [None, None, Some(audio.retained_resources_for_test())];
    let before = admissions.snapshot();
    assert!(admissions
        .try_admit_family(2, 3, &roles, &retained, Priority::Live)
        .is_none());
    assert_eq!(
        audio.family_id_for_test(),
        None,
        "refusal does not adopt half a family"
    );
    assert_eq!(admissions.snapshot(), before);
    drop(unrelated);
    let reservation =
        admissions.reserve_for_handoff(&cpu_role(1), std::time::Duration::from_secs(60));
    let before = admissions.snapshot();
    assert!(
        admissions
            .try_admit_family(2, 3, &roles, &retained, Priority::Live)
            .is_none(),
        "another viewer's handoff claim remains real usage"
    );
    assert_eq!(admissions.snapshot(), before);
    admissions.release_reservation(reservation);
    let (owner, video) = admissions
        .try_admit_family(2, 3, &roles, &retained, Priority::Live)
        .expect("existing AAC is adopted atomically beside both video roles");
    assert_eq!(audio.family_id_for_test(), Some(owner));
    assert_eq!(admissions.software_in_use(), 8, "AAC was counted once");
    drop(video);
    drop(audio);
    assert_eq!(admissions.software_in_use(), 0);
}

#[test]
fn ordinary_presentations_share_aac_with_distinct_video_under_current_global_bounds() {
    let admissions = Admissions::new();
    let before = admissions.snapshot();
    let (owner, mut first) = admissions
        .try_admit_family(2, 16, &[mixed(3), cpu_role(3)], &[None; 2], Priority::Live)
        .expect("first ordinary video and AAC");
    let audio = crate::vodencode::EncodePermit::from(first.pop().expect("shared AAC"));
    let second_roles = [mixed(2), cpu_role(3)];
    let retained = [None, Some(audio.retained_resources_for_test())];
    let unrelated = admissions
        .try_admit_software(16, 9, Priority::Live)
        .expect("another viewer fits beside the first presentation");
    let full = admissions.snapshot();
    assert!(
        admissions
            .try_admit_family(2, 16, &second_roles, &retained, Priority::Live)
            .is_none(),
        "distinct video is refused under real global CPU pressure"
    );
    assert_eq!(admissions.snapshot(), full);
    drop(unrelated);
    let full = admissions.snapshot();
    assert!(
        admissions
            .try_admit_family(2, 7, &second_roles, &retained, Priority::Live)
            .is_none(),
        "shared AAC cannot convert ordinary growth into an exclusive overrun"
    );
    assert_eq!(admissions.snapshot(), full);
    let (shared_owner, second) = admissions
        .try_admit_family(2, 16, &second_roles, &retained, Priority::Live)
        .expect("a different video recipe may share AAC when both pools have room");
    assert_eq!(shared_owner, owner);
    assert_eq!(second.len(), 1, "shared AAC is not reserved twice");
    assert_eq!(admissions.software_in_use(), 8);
    assert_eq!(admissions.in_use(), 2);
    let full = admissions.snapshot();
    assert!(
        admissions
            .try_admit_family(2, 16, &[mixed(1), cpu_role(3)], &retained, Priority::Live)
            .is_none(),
        "ordinary sharing still respects the global hardware cap"
    );
    assert_eq!(admissions.snapshot(), full);
    let spare = admissions
        .try_admit_software(16, 1, Priority::Live)
        .expect("the expanded ordinary owner remains nonexclusive");
    drop(spare);
    drop(first);
    assert_eq!(
        admissions.software_in_use(),
        5,
        "second video and one AAC remain"
    );
    drop(second);
    drop(audio);
    assert_eq!(admissions.snapshot(), before);
}

#[test]
fn continuous_family_rejects_conflicting_owners_foreign_pools_and_aliased_roles() {
    let admissions = Admissions::new();
    let roles = [cpu_role(1), cpu_role(1)];
    let (_, first) = admissions
        .try_admit_family(2, 12, &roles, &[None; 2], Priority::Live)
        .expect("first ordinary-size family");
    let (_, second) = admissions
        .try_admit_family(2, 12, &roles, &[None; 2], Priority::Live)
        .expect("second ordinary-size family");
    let first = first
        .into_iter()
        .map(crate::vodencode::EncodePermit::from)
        .collect::<Vec<_>>();
    let second = second
        .into_iter()
        .map(crate::vodencode::EncodePermit::from)
        .collect::<Vec<_>>();
    let before = admissions.snapshot();
    assert!(admissions
        .try_admit_family(
            2,
            12,
            &roles,
            &[
                Some(first[0].retained_resources_for_test()),
                Some(second[0].retained_resources_for_test())
            ],
            Priority::Live
        )
        .is_none());
    assert!(admissions
        .try_admit_family(
            2,
            12,
            &roles,
            &[Some(first[0].retained_resources_for_test()); 2],
            Priority::Live
        )
        .is_none());
    let foreign = Admissions::new();
    assert!(foreign
        .try_admit_family(
            2,
            12,
            &roles,
            &[Some(first[0].retained_resources_for_test()), None],
            Priority::Live
        )
        .is_none());
    assert_eq!(foreign.software_in_use(), 0);
    assert_eq!(admissions.snapshot(), before);
    drop(first);
    drop(second);
    assert_eq!(admissions.software_in_use(), 0);
}

#[test]
fn bounded_producer_groups_reserve_all_roles_or_nothing() {
    let admissions = Admissions::new();
    let audio = TranscodeResourceEstimate {
        hardware_slot: false,
        cpu_threads: 3,
        decoder_threads: Some(1),
    };
    let group = [mixed(2), mixed(2), audio];
    let before = admissions.snapshot();
    assert!(admissions
        .try_admit_bundles_claiming(1, 7, &group, Priority::Live, None)
        .is_none());
    assert_eq!(admissions.snapshot(), before, "GPU refusal reserves no CPU");
    assert!(admissions
        .try_admit_bundles_claiming(2, 6, &group, Priority::Live, None)
        .is_none());
    assert_eq!(
        admissions.snapshot(),
        before,
        "a group has no idle-pool oversize exception"
    );
    let mut permits = admissions
        .try_admit_bundles_claiming(2, 7, &group, Priority::Live, None)
        .expect("two video roles and shared AAC fit together");
    assert_eq!(permits.len(), 3);
    assert_eq!(admissions.snapshot().hardware_used, 2);
    assert_eq!(admissions.software_in_use(), 7);
    assert!(admissions
        .try_admit_bundle(2, 7, &audio, Priority::Speculative)
        .is_none());
    drop(permits.pop());
    assert_eq!(admissions.software_in_use(), 4);
    assert_eq!(admissions.snapshot().hardware_used, 2);
    let parent = crate::vodencode::EncodePermit::from(permits.remove(0));
    let retiring_worker = parent
        .clone()
        .try_claim_worker_for_test()
        .expect("first worker");
    assert!(parent.clone().try_claim_worker_for_test().is_none());
    assert_eq!(admissions.software_in_use(), 4);
    drop(retiring_worker);
    let retiring_worker = parent
        .clone()
        .try_claim_worker_for_test()
        .expect("reaped predecessor");
    assert!(parent.clone().try_claim_worker_for_test().is_none());
    drop(parent);
    drop(permits);
    assert_eq!(
        admissions.snapshot().hardware_used,
        1,
        "ending the parent must not release an unreaped worker's GPU"
    );
    assert_eq!(admissions.software_in_use(), 2);
    drop(retiring_worker);
    assert_eq!(admissions.snapshot(), before);
    assert!(admissions
        .try_admit_bundles_claiming(2, 7, &[], Priority::Live, None)
        .is_none());
    assert!(admissions
        .try_admit_bundles_claiming(4, 100, &[audio; 4], Priority::Live, None)
        .is_none());
    let overflow = [
        TranscodeResourceEstimate {
            cpu_threads: usize::MAX,
            ..audio
        },
        audio,
    ];
    assert!(admissions
        .try_admit_bundles_claiming(2, usize::MAX, &overflow, Priority::Live, None)
        .is_none());
    assert_eq!(admissions.snapshot(), before);
    let waiter = admissions.wait_for_slot();
    assert!(admissions
        .try_admit_bundles_claiming(2, 7, &group, Priority::Speculative, None)
        .is_none());
    drop(waiter);
    assert_eq!(admissions.snapshot(), before);
}

#[tokio::test]
async fn foreground_preparation_waits_for_companion_reap_within_its_deadline() {
    let admissions = Admissions::new();
    let resources = TranscodeResourceEstimate {
        hardware_slot: true,
        cpu_threads: 2,
        decoder_threads: None,
    };
    let _viewer = admissions
        .try_admit_bundle(2, 4, &resources, Priority::Live)
        .expect("current playback");
    let companion = admissions
        .try_admit_bundle(2, 4, &resources, Priority::Companion)
        .expect("companion fills the remaining bounded capacity");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let foreground = tokio::spawn({
        let admissions = admissions.clone();
        async move {
            crate::vodencode::admit_frozen_preparation(
                &admissions,
                2,
                4,
                &resources,
                Some(2),
                deadline,
            )
            .await
        }
    });

    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while !admissions.live_is_waiting() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("foreground registers its capacity waiter");
    assert!(!foreground.is_finished(), "the foreground waiter persists");
    // This is the companion worker's cooperative checkpoint: it observes
    // the real foreground waiter, then releases its actual pool permits.
    assert!(admissions.live_is_waiting());
    drop(companion);

    let admitted = foreground.await.expect("foreground task completed");
    assert!(
        admitted.is_ok(),
        "foreground receives the released capacity"
    );
    assert!(
        std::time::Instant::now() < deadline,
        "the original deadline remains in force"
    );
}
