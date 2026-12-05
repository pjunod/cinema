use super::*;

const T0: i64 = 1_764_790_000;

fn facts(_: Feature) -> FeatureFacts {
    FeatureFacts {
        setting: FeatureSetting::always(),
        applicable: true,
        active: None,
    }
}

fn cell_of(local: &LocalClusterFeatures, feature: Feature) -> &FeatureCell {
    &local
        .features
        .iter()
        .find(|row| row.id == feature.id())
        .expect("registered feature")
        .cell
}

#[test]
fn registry_ids_and_reasons_are_the_contracts() {
    let ids = Feature::ALL.map(Feature::id);
    assert_eq!(
        ids,
        [
            "remote_placement",
            "session_takeover",
            "control_relay",
            "source_forward",
            "receiver_forward",
            "peer_fetch",
            "shared_subtitles",
            "replica_reads",
            "clock_guard",
            "job_distribution",
            "livetv_workers",
            "activity_aggregation",
        ]
    );
    let placement = Feature::RemotePlacement
        .reasons()
        .iter()
        .map(|reason| reason.label())
        .collect::<Vec<_>>();
    assert_eq!(
        placement,
        [
            "placed",
            "admission_refused",
            "worker_failed",
            "clock_skipped",
            "grant_refused"
        ]
    );
    for feature in Feature::ALL {
        assert!(feature.reasons().len() <= MAX_REASONS, "{}", feature.id());
    }
}

#[test]
fn window_counts_only_the_last_hour_while_totals_keep_everything() {
    let recorder = Recorder::default();
    let feature = Feature::RemotePlacement;
    recorder.record_at(
        T0,
        feature,
        Reason::AdmissionRefused,
        "memory capacity unknown",
        Some("node-b"),
    );
    recorder.record_at(
        T0 + 1800,
        feature,
        Reason::AdmissionRefused,
        "memory capacity unknown",
        Some("node-b"),
    );
    let early = recorder.cell(T0 + 1800, feature);
    assert_eq!(early.outcomes_window["admission_refused"], 2);
    // Just past an hour after the first: only the second is in the window.
    let later = recorder.cell(T0 + WINDOW_SECONDS as i64 + 60, feature);
    assert_eq!(later.outcomes_window["admission_refused"], 1);
    assert_eq!(later.outcomes["admission_refused"], 2);
    assert_eq!(later.outcomes["placed"], 0);
    // A bucket reused a full window later restarts rather than accumulates.
    recorder.record_at(
        T0 + 2 * WINDOW_SECONDS as i64,
        feature,
        Reason::AdmissionRefused,
        "x",
        None,
    );
    let reused = recorder.cell(T0 + 2 * WINDOW_SECONDS as i64, feature);
    assert_eq!(reused.outcomes_window["admission_refused"], 1);
    assert_eq!(reused.outcomes["admission_refused"], 3);
}

#[test]
fn the_refusal_ring_is_bounded_newest_first_and_skips_successes() {
    let recorder = Recorder::default();
    let feature = Feature::SourceForward;
    for offset in 0..(RING_ENTRIES as i64 + 8) {
        recorder.record_at(
            T0 + offset,
            feature,
            Reason::Failed,
            "owner did not answer",
            Some("node-c"),
        );
        recorder.record_at(T0 + offset, feature, Reason::Started, "", Some("node-c"));
    }
    let cell = recorder.cell(T0 + 100, feature);
    assert_eq!(cell.recent_refusals.len(), RING_ENTRIES);
    assert_eq!(cell.recent_refusals[0].unix, T0 + RING_ENTRIES as i64 + 7);
    assert!(cell
        .recent_refusals
        .iter()
        .all(|entry| entry.reason == "failed"));
    assert_eq!(cell.last_success_unix, Some(T0 + RING_ENTRIES as i64 + 7));
    assert_eq!(cell.last_refusal_unix, Some(T0 + RING_ENTRIES as i64 + 7));
}

#[test]
fn details_and_peer_ids_are_bounded_on_a_char_boundary() {
    let recorder = Recorder::default();
    let long = "é".repeat(MAX_DETAIL_BYTES);
    recorder.record_at(
        T0,
        Feature::PeerFetch,
        Reason::Failed,
        &long,
        Some(&"n".repeat(500)),
    );
    let cell = recorder.cell(T0, Feature::PeerFetch);
    let entry = &cell.recent_refusals[0];
    assert!(entry.detail.len() <= MAX_DETAIL_BYTES);
    assert!(entry.peer_node_id.as_ref().expect("peer").len() <= MAX_PEER_ID_BYTES);
}

#[test]
fn state_follows_the_contract_rule() {
    let on = FeatureSetting::always();
    let off = FeatureSetting {
        kind: "toggle".into(),
        enabled: false,
        value: None,
    };
    let window = |pairs: &[(&str, u64)]| {
        pairs
            .iter()
            .map(|(reason, count)| ((*reason).to_owned(), *count))
            .collect::<BTreeMap<_, _>>()
    };
    let rp = Feature::RemotePlacement;
    assert_eq!(
        derive_state(rp, &on, true, &window(&[("admission_refused", 17)])),
        "cannot_admit"
    );
    assert_eq!(
        derive_state(
            rp,
            &on,
            true,
            &window(&[("placed", 1), ("worker_failed", 2)])
        ),
        "refusing_some"
    );
    assert_eq!(
        derive_state(rp, &on, true, &window(&[("placed", 3)])),
        "working"
    );
    assert_eq!(derive_state(rp, &on, true, &window(&[])), "idle");
    assert_eq!(
        derive_state(rp, &off, true, &window(&[("admission_refused", 1)])),
        "off"
    );
    assert_eq!(derive_state(rp, &on, false, &window(&[])), "not_applicable");
    assert_eq!(
        derive_state(
            Feature::ReplicaReads,
            &on,
            true,
            &window(&[("leader_fallback", 4)])
        ),
        "falling_back"
    );
    // The clock guard refusing is the guard working, not a broken feature.
    assert_eq!(
        derive_state(Feature::ClockGuard, &on, true, &window(&[("refused", 2)])),
        "working"
    );
}

#[test]
fn an_unknown_ceiling_is_cannot_admit_and_unreadies_gated_features() {
    let mut capacity = plurx_core::adaptive_resources::ResourceCapacity::from(
        plurx_core::process::observation::Metric::Known(
            plurx_core::adaptive_resources::ResourceVector::default(),
        ),
    );
    let known = NodeAdmission::from_capacity(&capacity);
    assert!(known.can_admit && known.unknown_dimensions.is_empty());
    capacity.memory_bytes = plurx_core::process::observation::Metric::Unknown(
        plurx_core::process::observation::UnknownReason::InsufficientEvidence,
    );
    let unknown = NodeAdmission::from_capacity(&capacity);
    assert!(!unknown.can_admit);
    assert_eq!(unknown.unknown_dimensions, ["memory"]);

    let recorder = Recorder::default();
    let local = local_features_from(&recorder, T0, "node-a".into(), Some(unknown), facts);
    assert!(!cell_of(&local, Feature::RemotePlacement).ready);
    assert!(!cell_of(&local, Feature::SourceForward).ready);
    assert!(cell_of(&local, Feature::ControlRelay).ready);
    // With no outcomes yet, the node's own verdict is the evidence.
    assert_eq!(
        cell_of(&local, Feature::RemotePlacement).state,
        "cannot_admit"
    );
    assert_eq!(
        cell_of(&local, Feature::SourceForward).state,
        "cannot_admit"
    );
    assert_eq!(cell_of(&local, Feature::ControlRelay).state, "idle");
}

#[test]
fn admission_refusals_window_counts_the_last_hour_with_first_and_last_times() {
    let window = AdmissionWindow::default();
    assert_eq!(
        window.summary(T0),
        RefusalWindow {
            count: 0,
            first_unix: None,
            last_unix: None
        }
    );
    window.record_at(T0 - 7200);
    window.record_at(T0 - 600);
    window.record_at(T0 - 590);
    window.record_at(T0);
    assert_eq!(
        window.summary(T0),
        RefusalWindow {
            count: 3,
            first_unix: Some(T0 - 600),
            last_unix: Some(T0)
        }
    );
    let mut capacity = plurx_core::adaptive_resources::ResourceCapacity::from(
        plurx_core::process::observation::Metric::Known(
            plurx_core::adaptive_resources::ResourceVector::default(),
        ),
    );
    capacity.memory_bytes = plurx_core::process::observation::Metric::Unknown(
        plurx_core::process::observation::UnknownReason::InsufficientEvidence,
    );
    let admission = NodeAdmission::from_capacity(&capacity).with_refusals(window.summary(T0));
    let json = serde_json::to_value(&admission).expect("admission");
    assert_eq!(json["refusals_window"], 3);
    assert_eq!(json["first_refusal_unix"], T0 - 600);
    assert_eq!(json["last_refusal_unix"], T0);
    let bare = serde_json::to_value(NodeAdmission::from_capacity(&capacity)).expect("bare");
    assert!(bare.get("refusals_window").is_none());

    // A bucket reused an hour later forgets its earlier minute.
    window.record_at(T0 + 3600);
    assert_eq!(window.summary(T0 + 3600).count, 1);
}

#[test]
fn refusing_features_lists_cannot_admit_cells() {
    let recorder = Recorder::default();
    recorder.record_at(
        T0,
        Feature::RemotePlacement,
        Reason::AdmissionRefused,
        "memory capacity unknown",
        Some("node-b"),
    );
    recorder.record_at(T0, Feature::ControlRelay, Reason::Relayed, "", None);
    let local = local_features_from(&recorder, T0, "node-a".into(), None, facts);
    assert_eq!(refusing_features(&local), ["remote_placement"]);
}

#[test]
fn ledger_refusals_name_their_dimension_and_whether_it_was_unknown() {
    use plurx_core::adaptive_resources::{AdmissionRefusal, ResourceDimension};
    let mut capacity = plurx_core::adaptive_resources::ResourceCapacity::from(
        plurx_core::process::observation::Metric::Known(
            plurx_core::adaptive_resources::ResourceVector::default(),
        ),
    );
    assert_eq!(
        classify_ledger_refusal(
            Some(AdmissionRefusal::HardLimit(ResourceDimension::Cpu)),
            Some(&capacity)
        ),
        (AdmissionDimension::Cpu, false)
    );
    assert_eq!(
        classify_ledger_refusal(Some(AdmissionRefusal::LedgerFull), Some(&capacity)),
        (AdmissionDimension::Ledger, false)
    );
    capacity.memory_bytes = plurx_core::process::observation::Metric::Unknown(
        plurx_core::process::observation::UnknownReason::InsufficientEvidence,
    );
    // An unavailable ledger is the ledger, even beside an Unknown ceiling.
    assert_eq!(
        classify_ledger_refusal(Some(AdmissionRefusal::Unavailable), Some(&capacity)),
        (AdmissionDimension::Ledger, false)
    );
    capacity.memory_bytes = plurx_core::process::observation::Metric::Unknown(
        plurx_core::process::observation::UnknownReason::InsufficientEvidence,
    );
    assert_eq!(
        classify_ledger_refusal(
            Some(AdmissionRefusal::InsufficientEvidence),
            Some(&capacity)
        ),
        (AdmissionDimension::Memory, true)
    );
    let before =
        admission_refusal_count(AdmissionPath::LocalDirect, AdmissionDimension::Memory, true);
    record_admission_refusal(AdmissionPath::LocalDirect, AdmissionDimension::Memory, true);
    assert_eq!(
        admission_refusal_count(AdmissionPath::LocalDirect, AdmissionDimension::Memory, true),
        before + 1
    );
    assert!(prometheus().contains(
        "plurx_admission_refusals_total{path=\"local_direct\",dimension=\"memory\",unknown=\"true\"}"
    ));
}

#[test]
fn every_registered_outcome_is_exported_with_fixed_labels() {
    let before = count(Feature::RemotePlacement, Reason::AdmissionRefused);
    record_peer(
        Feature::RemotePlacement,
        Reason::AdmissionRefused,
        "memory capacity unknown",
        "node-b",
    );
    assert_eq!(
        count(Feature::RemotePlacement, Reason::AdmissionRefused),
        before + 1
    );
    let text = prometheus();
    let series = text
        .lines()
        .filter(|line| line.starts_with("plurx_cluster_feature_outcomes_total{"))
        .count();
    let expected = Feature::ALL
        .iter()
        .map(|feature| feature.reasons().len())
        .sum::<usize>();
    assert_eq!(series, expected);
    assert!(text.contains(
        "plurx_cluster_feature_outcomes_total{feature=\"remote_placement\",reason=\"admission_refused\"}"
    ));
}

/// The contract's JSON example decodes into the endpoint's types and
/// re-encodes to the same value.
#[test]
fn the_contract_example_round_trips() {
    let example = serde_json::json!({
      "generated_unix": 1764790000,
      "window_seconds": 3600,
      "nodes": [{"node_id": "node-a", "name": "node-a", "reachable": true,
                 "admission": {"can_admit": false,
                               "unknown_dimensions": ["memory"]}}],
      "features": [{
        "id": "remote_placement",
        "setting": {"kind": "toggle", "enabled": true},
        "nodes": [{
          "node_id": "node-a",
          "state": "cannot_admit",
          "ready": false,
          "outcomes": {"placed": 0, "admission_refused": 17},
          "outcomes_window": {"placed": 0, "admission_refused": 17},
          "last_success_unix": null,
          "last_refusal_unix": 1764789720,
          "recent_refusals": [{"unix": 1764789720,
                               "reason": "admission_refused",
                               "detail": "memory capacity unknown",
                               "peer_node_id": "node-b"}]
        }]
      }]
    });
    let decoded: ClusterFeatures = serde_json::from_value(example.clone()).expect("contract shape");
    assert_eq!(serde_json::to_value(&decoded).expect("encode"), example);
}

#[test]
fn assembly_keeps_unreachable_nodes_without_cells_and_marks_silent_features() {
    let recorder = Recorder::default();
    recorder.record_at(
        T0,
        Feature::RemotePlacement,
        Reason::Placed,
        "",
        Some("node-b"),
    );
    let node_a = local_features_from(&recorder, T0, "node-a".into(), None, facts);
    let mut node_b = local_features_from(&Recorder::default(), T0, "node-b".into(), None, facts);
    // An older peer that does not know one feature, and knows a newer one.
    node_b.features.retain(|row| row.id != "peer_fetch");
    let mut newer = node_b.features[0].clone();
    newer.id = "future_feature".into();
    node_b.features.push(newer);
    let assembled = assemble(
        T0,
        vec![
            NodeReport::Answered(node_a),
            NodeReport::Answered(node_b),
            NodeReport::Unreachable {
                node_id: "node-c".into(),
                name: "node-c".into(),
            },
        ],
    );
    assert_eq!(assembled.window_seconds, WINDOW_SECONDS);
    assert_eq!(assembled.nodes.len(), 3);
    assert!(!assembled.nodes[2].reachable);
    let ids = assembled
        .features
        .iter()
        .map(|row| row.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids[..12], Feature::ALL.map(Feature::id));
    assert_eq!(ids[12], "future_feature");
    for row in &assembled.features[..12] {
        assert_eq!(row.nodes.len(), 2, "{}", row.id);
        assert!(row.nodes.iter().all(|cell| cell.node_id != "node-c"));
    }
    let peer_fetch = &assembled.features[5];
    assert_eq!(peer_fetch.nodes[1].state, "not_reporting");
    assert_eq!(assembled.features[0].nodes[0].state, "working");
}

#[test]
fn can_admit_is_the_ledgers_evidence_rule_for_an_adaptive_reservation() {
    use plurx_core::process::observation::{Metric, UnknownReason};
    let known = || {
        plurx_core::adaptive_resources::ResourceCapacity::from(Metric::Known(
            plurx_core::adaptive_resources::ResourceVector::default(),
        ))
    };
    let unknown = Metric::Unknown(UnknownReason::InsufficientEvidence);
    // Device slots are not part of an adaptive reservation: Unknown there
    // refuses nothing.
    let mut capacity = known();
    capacity.hardware_slots = unknown;
    capacity.tuner_slots = unknown;
    assert!(NodeAdmission::from_capacity(&capacity).can_admit);
    // Every measured dimension is: the producer and the segments it writes.
    for label in [
        "cpu",
        "memory",
        "handles",
        "processes",
        "kernel_tasks",
        "scratch",
    ] {
        let mut capacity = known();
        match label {
            "cpu" => capacity.cpu_ns_per_second = unknown,
            "memory" => capacity.memory_bytes = unknown,
            "handles" => capacity.handles = unknown,
            "processes" => capacity.processes = unknown,
            "kernel_tasks" => capacity.kernel_tasks = unknown,
            _ => capacity.scratch_bytes = unknown,
        }
        let admission = NodeAdmission::from_capacity(&capacity);
        assert!(!admission.can_admit, "{label} Unknown must refuse");
        assert_eq!(admission.unknown_dimensions, [label]);
    }
}

#[test]
fn a_node_off_linux_reports_no_admission_verdict() {
    // Off Linux the ledger cannot measure handles, kernel tasks or scratch
    // by design; that must not read as "cannot admit".
    let capacity = plurx_core::adaptive_resources::ResourceCapacity::default();
    assert_eq!(admission_verdict(false, Ok(&capacity)), None);
    assert_eq!(admission_verdict(false, Err(())), None);
    assert!(
        !admission_verdict(true, Ok(&capacity))
            .expect("linux")
            .can_admit
    );
    assert_eq!(
        admission_verdict(true, Err(())),
        Some(NodeAdmission::default())
    );
}

#[test]
fn sampled_core_counters_record_only_what_happened_since_the_last_sample() {
    let recorder = Recorder::default();
    let mut totals = SampledTotals::default();
    totals.sample(
        &recorder,
        T0,
        Some((10, 2)),
        &[("unbounded", 0), ("stale", 3)],
    );
    totals.sample(
        &recorder,
        T0 + 15,
        Some((14, 2)),
        &[("unbounded", 1), ("stale", 3)],
    );
    let replica = recorder.cell(T0 + 15, Feature::ReplicaReads);
    assert_eq!(replica.outcomes["local"], 14);
    assert_eq!(replica.outcomes["leader_fallback"], 2);
    let clock = recorder.cell(T0 + 15, Feature::ClockGuard);
    assert_eq!(clock.outcomes["refused"], 4);
    // One ring entry per non-empty batch, naming its cause and size.
    let details: Vec<_> = clock
        .recent_refusals
        .iter()
        .map(|entry| entry.detail.as_str())
        .collect();
    assert_eq!(
        details,
        ["1 refused: clock unbounded", "3 refused: clock stale"]
    );
    // A reader whose counters restart is counted from zero, not negative.
    totals.sample(&recorder, T0 + 30, Some((1, 0)), &[]);
    assert_eq!(
        recorder.cell(T0 + 30, Feature::ReplicaReads).outcomes["local"],
        15
    );
    // A node with no replicated reader samples nothing.
    totals.sample(&recorder, T0 + 45, None, &[]);
    assert_eq!(
        recorder.cell(T0 + 45, Feature::ReplicaReads).outcomes["local"],
        15
    );
}

#[test]
fn an_idle_live_tv_worker_is_idle_and_held_streams_are_its_work() {
    let worker = |enabled: bool, held: u64| {
        move |feature: Feature| FeatureFacts {
            setting: FeatureSetting::toggle(enabled),
            applicable: true,
            active: (feature == Feature::LivetvWorkers).then_some(held),
        }
    };
    // Enabled, nothing tuned, nothing failed: idle and ready on every node,
    // whatever the tuner cache last saw. This is the regression: every node
    // read `cannot_admit` and raised the page banner.
    let recorder = Recorder::default();
    let idle = local_features_from(&recorder, T0, "node-a".into(), None, worker(true, 0));
    let cell = cell_of(&idle, Feature::LivetvWorkers);
    assert_eq!((cell.state.as_str(), cell.ready), ("idle", true));
    assert_eq!(cell.active, Some(0));
    assert!(refusing_features(&idle).is_empty());
    // Tuner streams held now are work even before a start enters the window.
    let streaming = local_features_from(&recorder, T0, "node-a".into(), None, worker(true, 2));
    let cell = cell_of(&streaming, Feature::LivetvWorkers);
    assert_eq!((cell.state.as_str(), cell.active), ("working", Some(2)));
    // A worker whose starts only fail cannot admit; one still carrying
    // streams is refusing some, never hidden as working.
    recorder.record_at(
        T0,
        Feature::LivetvWorkers,
        Reason::Failed,
        "the HDHomeRun did not answer",
        None,
    );
    let failing = local_features_from(&recorder, T0, "node-a".into(), None, worker(true, 0));
    assert_eq!(
        cell_of(&failing, Feature::LivetvWorkers).state,
        "cannot_admit"
    );
    assert_eq!(refusing_features(&failing), ["livetv_workers"]);
    let partly = local_features_from(&recorder, T0, "node-a".into(), None, worker(true, 1));
    assert_eq!(
        cell_of(&partly, Feature::LivetvWorkers).state,
        "refusing_some"
    );
    // Live TV off: off, and no gauge on the wire.
    let off = local_features_from(&recorder, T0, "node-a".into(), None, worker(false, 3));
    let cell = cell_of(&off, Feature::LivetvWorkers);
    assert_eq!((cell.state.as_str(), cell.active), ("off", None));
}

#[test]
fn live_tv_start_errors_count_only_the_workers_own_failures() {
    use crate::live_tv::LiveTvError as E;
    let m = String::new;
    for error in [
        E::ChannelNotFound(m()),
        E::DrmUnsupported(m()),
        E::CodecUnsupported(m()),
        E::Disabled(m()),
        E::Conflict(m()),
        E::CapabilityExpired(m()),
        E::InvalidConfig(m()),
    ] {
        assert_eq!(error.worker_outcome(), None, "{error:?} is the caller's");
    }
    for error in [
        E::Capacity(m()),
        E::EncoderCapacity(m()),
        E::TunerUnavailable(m()),
    ] {
        assert_eq!(error.worker_outcome(), Some(Reason::Refused), "{error:?}");
    }
    for error in [
        E::DeviceUnavailable(m()),
        E::InvalidResponse(m()),
        E::OwnerUnavailable(m()),
        E::StartupTimeout(m()),
        E::SourceFormatChanged(m()),
        E::StreamFailed(m()),
    ] {
        assert_eq!(error.worker_outcome(), Some(Reason::Failed), "{error:?}");
    }
}
