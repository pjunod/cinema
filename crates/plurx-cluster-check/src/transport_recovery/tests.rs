use super::*;

fn write(ordinal: u32, at: i64) -> AcknowledgedRecoveryWrite {
    AcknowledgedRecoveryWrite {
        key: format!("cluster.transport-recovery.learner.01.{ordinal:06}"),
        value_sha256: "b".repeat(64),
        acknowledged_at_unix_ms: at,
    }
}

fn role_campaign_with_cycles(
    role: RecoveryRole,
    minimum: u64,
    cycles_required: u32,
) -> RecoveryRoleCampaign {
    let marker = format!("transport-recovery-{}-image-v1", role.label());
    let cycles = (1..=cycles_required)
        .map(|cycle| {
            let writes = vec![
                write(cycle.saturating_mul(3), 1_500),
                write(cycle.saturating_mul(3).saturating_add(1), 2_500),
                write(cycle.saturating_mul(3).saturating_add(2), 3_500),
            ];
            let digest = acknowledged_write_digest(&writes);
            let snapshot = SnapshotFileEvidence {
                snapshot_id: format!("00000000-0000-7000-8000-{cycle:012}"),
                bytes: minimum,
                sha256: "a".repeat(64),
            };
            RecoveryCycleEvidence {
                role,
                cycle,
                recovery_started_at_unix_ms: 2_000,
                recovery_finished_at_unix_ms: 7_000,
                snapshot_index: u64::from(cycle) * 300,
                purged_index: u64::from(cycle) * 300,
                applied_index: u64::from(cycle) * 300 + 1,
                source_snapshot: snapshot.clone(),
                installed_snapshot: snapshot,
                image: RecoveryImageEvidence {
                    marker: marker.clone(),
                    minimum_sqlite_bytes: minimum,
                    rows: 24,
                    payload_bytes: minimum,
                    content_sha256: "c".repeat(64),
                },
                source_outbound: SourceOutboundTransportEvidence {
                    observing_node_id: 1,
                    target_node_id: TARGET_NODE,
                    attempt_id: u64::from(cycle),
                    attempt_started_at_unix_ms: 2_100,
                    completed_at_unix_ms: 6_000,
                    attempted_bytes: minimum,
                    acknowledged_bytes: minimum,
                    total_bytes: minimum,
                    attempts: 1,
                    reconnect_count: 0,
                    retry_count: 0,
                    elapsed_millis: 3_900,
                },
                target_inbound: TargetInboundTransportEvidence {
                    observing_node_id: TARGET_NODE,
                    source_node_id: 1,
                    attempt_id: u64::from(cycle),
                    receive_started_at_unix_ms: 2_200,
                    last_local_receive_at_unix_ms: 5_510,
                    install_started_at_unix_ms: 5_000,
                    install_completed_at_unix_ms: 5_500,
                    received_bytes: minimum,
                    total_bytes: minimum,
                    transfer_millis: 2_800,
                    install_millis: 500,
                },
                recovery_millis: 5_000,
                acknowledged_writes: writes,
                acknowledged_write_digest: digest.clone(),
                target_write_digest: digest,
                node_resources: (1..=TARGET_NODE)
                    .map(|node_id| RecoveryNodeResourceEvidence {
                        node_id,
                        kind: if node_id == TARGET_NODE {
                            RecoveryResourceNodeKind::RestartedTarget
                        } else {
                            RecoveryResourceNodeKind::PersistentSourceVoter
                        },
                        baseline: ProcessResourceCount {
                            threads: 12,
                            sockets: 8,
                            owned_async_tasks: 10,
                            raft_stream_sockets: 0,
                            raft_stream_async_tasks: 0,
                            raft_streams_in_use: 0,
                        },
                        baseline_leader: node_id == 1,
                        post_quiescence: ProcessResourceCount {
                            threads: 12,
                            sockets: 8,
                            owned_async_tasks: 10,
                            raft_stream_sockets: 0,
                            raft_stream_async_tasks: 0,
                            raft_streams_in_use: 0,
                        },
                        post_quiescence_leader: node_id == 1,
                    })
                    .collect(),
            }
        })
        .collect::<Vec<_>>();
    RecoveryRoleCampaign {
        role,
        cycles_required,
        minimum_sqlite_bytes: minimum,
        worst_durations: worst_durations(&cycles),
        resource_envelopes: resource_envelopes(&cycles).expect("fixture envelopes"),
        cycles,
    }
}

fn role_campaign(role: RecoveryRole, minimum: u64) -> RecoveryRoleCampaign {
    role_campaign_with_cycles(role, minimum, TRANSPORT_RECOVERY_CYCLES_PER_ROLE)
}

/// Rewrite one node's post-quiescence series across a campaign and
/// re-derive the floors from it, the way the harness would have recorded
/// them. `series(cycle)` is the count for `cycle` in `1..=20`.
fn with_node_series(
    campaign: &mut RecoveryRoleCampaign,
    node_index: usize,
    series: impl Fn(u32) -> ProcessResourceCount,
) {
    for cycle in &mut campaign.cycles {
        cycle.node_resources[node_index].post_quiescence = series(cycle.cycle);
    }
    campaign.resource_envelopes =
        resource_envelopes(&campaign.cycles).expect("rewritten envelopes");
}

fn counts(threads: u64, sockets: u64, owned_async_tasks: u64) -> ProcessResourceCount {
    ProcessResourceCount {
        threads,
        sockets,
        owned_async_tasks,
        raft_stream_sockets: 0,
        raft_stream_async_tasks: 0,
        raft_streams_in_use: 0,
    }
}

/// `sample` with `sockets` of its sockets and `tasks` of its owned tasks held
/// by Raft streams, `in_use` of which are with a live client.
fn streams(
    mut sample: ProcessResourceCount,
    sockets: u64,
    tasks: u64,
    in_use: u64,
) -> ProcessResourceCount {
    sample.raft_stream_sockets = sockets;
    sample.raft_stream_async_tasks = tasks;
    sample.raft_streams_in_use = in_use;
    sample
}

fn artifact() -> ClusterTransportRecoveryArtifact {
    ClusterTransportRecoveryArtifact {
        schema_version: TRANSPORT_RECOVERY_ARTIFACT_SCHEMA_VERSION,
        evidence_scope: EVIDENCE_SCOPE.to_owned(),
        build_sha: "d".repeat(40),
        platform: "linux".to_owned(),
        started_at_unix_ms: 1_000,
        finished_at_unix_ms: 10_000,
        snapshot_policy: RecoverySnapshotPolicy {
            validation_only: true,
            logs_since_last: TRANSPORT_RECOVERY_SNAPSHOT_LOGS_SINCE_LAST,
            production_default_unchanged: true,
        },
        transport: RecoveryTransportContract {
            raft_transport: "hiqlite_production_tls_chunked_snapshot".to_owned(),
            api_writer_transport: "hiqlite_production_tls_websocket".to_owned(),
            tls_enabled: true,
            tls_certificate_verification_disabled_for_self_signed_harness: true,
            separate_node_processes: true,
            separate_writer_process: true,
        },
        resource_blocking_thread_keep_alive_millis: duration_millis(BLOCKING_THREAD_KEEP_ALIVE),
        resource_thread_envelope_allowance: THREAD_ENVELOPE_ALLOWANCE,
        resource_socket_envelope_allowance: SOCKET_ENVELOPE_ALLOWANCE,
        resource_owned_async_task_envelope_allowance: OWNED_ASYNC_TASK_ENVELOPE_ALLOWANCE,
        resource_cleanup_horizon_millis: duration_millis(RESOURCE_CLEANUP_HORIZON),
        resource_stable_samples: RESOURCE_STABLE_SAMPLES,
        resource_thread_floor_samples: RESOURCE_THREAD_FLOOR_SAMPLES,
        learner: role_campaign(RecoveryRole::Learner, TRANSPORT_RECOVERY_SMALL_IMAGE_BYTES),
        voter: role_campaign(RecoveryRole::Voter, TRANSPORT_RECOVERY_LARGE_IMAGE_BYTES),
    }
}

fn role_report(role: RecoveryRole, cycles_required: u32) -> TransportRecoveryRoleReport {
    let campaign = role_campaign_with_cycles(role, role.minimum_sqlite_bytes(), cycles_required);
    TransportRecoveryRoleReport {
        schema_version: TRANSPORT_RECOVERY_ROLE_REPORT_SCHEMA_VERSION,
        kind: ROLE_REPORT_KIND.to_owned(),
        execution_id: "test-execution-1".to_owned(),
        build_sha: "d".repeat(40),
        platform: "linux".to_owned(),
        build_profile: build_profile_descriptor(),
        started_at_unix_ms: 1_000,
        finished_at_unix_ms: 10_000,
        scope: role_report_scope(cycles_required),
        resource_envelope_asserted: envelope_is_asserted(&campaign.resource_envelopes),
        snapshot_policy: fixed_snapshot_policy(),
        transport: fixed_transport_contract(),
        resource_blocking_thread_keep_alive_millis: duration_millis(BLOCKING_THREAD_KEEP_ALIVE),
        resource_thread_envelope_allowance: THREAD_ENVELOPE_ALLOWANCE,
        resource_socket_envelope_allowance: SOCKET_ENVELOPE_ALLOWANCE,
        resource_owned_async_task_envelope_allowance: OWNED_ASYNC_TASK_ENVELOPE_ALLOWANCE,
        resource_cleanup_horizon_millis: duration_millis(RESOURCE_CLEANUP_HORIZON),
        resource_stable_samples: RESOURCE_STABLE_SAMPLES,
        resource_thread_floor_samples: RESOURCE_THREAD_FLOOR_SAMPLES,
        campaign,
    }
}

#[test]
fn build_profile_descriptor_names_the_compiled_profile_and_assertions() {
    let descriptor = build_profile_descriptor();
    assert!(descriptor.starts_with("profile="), "{descriptor}");
    assert!(descriptor.contains(";opt-level="), "{descriptor}");
    assert!(descriptor.contains(";debug="), "{descriptor}");
    let assertion = if cfg!(debug_assertions) { "on" } else { "off" };
    assert!(
        descriptor.ends_with(&format!(";debug-assertions={assertion}")),
        "{descriptor}"
    );
}

fn role_plan(role: RecoveryRole, root: &Path) -> RecoveryRolePlan {
    RecoveryRolePlan {
        role,
        cycles_required: 3,
        execution_id: "test-execution-1".to_owned(),
        output: root.join(format!("{}-role.json", role.label())),
        diagnostics_dir: root.join(format!("{}-diagnostics", role.label())),
        max_runtime_seconds: None,
    }
}

fn empty_cleanup_summary() -> CleanupSummary {
    CleanupSummary {
        attempted: false,
        budget_millis: duration_millis(CLEANUP_BUDGET),
        registered_processes: 0,
        reaped_processes: 0,
        surviving_processes: Vec::new(),
    }
}

fn create_test_diagnostics(plan: &RecoveryRolePlan) -> RecoveryDiagnostics {
    std::fs::create_dir(&plan.diagnostics_dir).expect("create diagnostics directory");
    RecoveryDiagnostics::create(
        plan,
        &"d".repeat(40),
        &build_profile_descriptor(),
        diagnostic_contracts(plan.role),
        1,
    )
    .expect("create diagnostics")
}

#[test]
fn complete_twenty_plus_twenty_artifact_is_accepted() {
    validate_transport_recovery_artifact(&artifact()).expect("valid recovery artifact");
}

#[test]
fn role_cli_requires_every_explicit_input_and_rejects_ambiguous_paths() {
    let valid = vec![
        "--role".to_owned(),
        "learner".to_owned(),
        "--cycles".to_owned(),
        "3".to_owned(),
        "--execution-id".to_owned(),
        "run_1.ok".to_owned(),
        "--output".to_owned(),
        "target/role.json".to_owned(),
        "--diagnostics-dir".to_owned(),
        "target/diagnostics".to_owned(),
        "--max-runtime-seconds".to_owned(),
        "30".to_owned(),
    ];
    let plan = parse_recovery_role_plan(&valid).expect("valid role plan");
    assert_eq!(plan.role, RecoveryRole::Learner);
    assert_eq!(plan.cycles_required, 3);
    assert_eq!(plan.max_runtime_seconds, Some(30));

    for invalid in [
        vec![],
        vec!["--unknown".to_owned(), "x".to_owned()],
        vec!["--role".to_owned()],
        [valid.clone(), vec!["--role".to_owned(), "voter".to_owned()]].concat(),
    ] {
        assert!(parse_recovery_role_plan(&invalid).is_err(), "{invalid:?}");
    }
    for (position, replacement) in [(1, "unsupported"), (3, "0"), (5, "bad/path"), (11, "0")] {
        let mut invalid = valid.clone();
        invalid[position] = replacement.to_owned();
        assert!(parse_recovery_role_plan(&invalid).is_err(), "{invalid:?}");
    }
    let mut colliding = valid;
    colliding[9] = "target/role.json/diagnostics".to_owned();
    assert!(parse_recovery_role_plan(&colliding).is_err());
}

#[test]
fn assembly_cli_is_strict_and_refuses_path_collisions() {
    let valid = vec![
        "--execution-id".to_owned(),
        "paired-1".to_owned(),
        "--voter".to_owned(),
        "voter.json".to_owned(),
        "--learner".to_owned(),
        "learner.json".to_owned(),
        "--output".to_owned(),
        "combined.json".to_owned(),
    ];
    assert!(parse_recovery_assemble_plan(&valid).is_ok());
    for invalid in [
        vec![],
        vec!["--unexpected".to_owned(), "x".to_owned()],
        [
            valid.clone(),
            vec!["--voter".to_owned(), "another.json".to_owned()],
        ]
        .concat(),
    ] {
        assert!(parse_recovery_assemble_plan(&invalid).is_err());
    }
    let mut colliding = valid;
    colliding[7] = "voter.json".to_owned();
    assert!(parse_recovery_assemble_plan(&colliding).is_err());
}

#[test]
fn bounded_role_reports_derive_scope_and_resource_assertion() {
    for (cycles, scope, asserted) in [
        (1, RecoveryRoleReportScope::Smoke, false),
        (18, RecoveryRoleReportScope::Smoke, false),
        (19, RecoveryRoleReportScope::Smoke, true),
        (20, RecoveryRoleReportScope::QualificationRole, true),
    ] {
        let report = role_report(RecoveryRole::Voter, cycles);
        assert_eq!(report.scope, scope);
        assert_eq!(report.resource_envelope_asserted, asserted);
        validate_transport_recovery_role_report(&report)
            .unwrap_or_else(|error| panic!("{cycles}-cycle report failed: {error:#}"));
    }
}

fn pending_snapshot_status(snapshot_index: Option<u64>) -> RecoveryRuntimeStatus {
    RecoveryRuntimeStatus {
        last_log_index: Some(1000),
        snapshot_index,
        purged_index: None,
        applied_index: Some(1000),
        install_ok_count: 0,
        last_install_observed_at_unix_ms: None,
        last_install_elapsed_nanos: None,
        transport: hiqlite::SnapshotTransportStatus {
            schema_version: 1,
            observing_node_id: 1,
            observed_at_unix_ms: 0,
            owned_async_tasks: 0,
            raft_connection_async_tasks: 0,
            raft_connections: Vec::new(),
            observations: Vec::new(),
            local_request_started_at: None,
            local_receipt_at: None,
        },
    }
}

#[tokio::test]
async fn delayed_snapshot_publication_finishes_without_additional_writes() {
    let mut writes = Vec::new();
    let mut observations = [None, Some(41), Some(40), Some(42)].into_iter();
    let mut publication_polls = 0;
    let status = await_triggered_snapshot(
        Some(41),
        Instant::now() + Duration::from_secs(5),
        async |ordinal| {
            if let Some(ordinal) = ordinal {
                assert_eq!(publication_polls, 0, "writes restarted during publication");
                writes.push(ordinal);
                Ok(pending_snapshot_status(Some(41)))
            } else {
                publication_polls += 1;
                Ok(pending_snapshot_status(
                    observations.next().expect("bounded observations"),
                ))
            }
        },
    )
    .await
    .expect("asynchronous publication can finish after the bounded write burst");
    assert_eq!(status.snapshot_index, Some(42));
    assert_eq!(publication_polls, 4);
    assert_eq!(writes, (0..768).collect::<Vec<_>>());
}

#[tokio::test]
async fn unchanged_snapshot_expires_under_the_original_deadline() {
    let deadline = Instant::now() + Duration::from_millis(750);
    let mut writes = Vec::new();
    let mut publication_polls = 0;
    let error = await_triggered_snapshot(Some(41), deadline, async |ordinal| {
        if let Some(ordinal) = ordinal {
            assert_eq!(publication_polls, 0, "expired work must not restart writes");
            writes.push(ordinal);
        } else {
            publication_polls += 1;
        }
        Ok(pending_snapshot_status(Some(41)))
    })
    .await
    .expect_err("an unchanged completed snapshot cannot renew the deadline");
    assert!(error.to_string().contains("snapshot publication"));
    assert!(Instant::now() >= deadline);
    assert!(publication_polls > 0);
    assert_eq!(writes, (0..768).collect::<Vec<_>>());
}

#[test]
fn retained_identity_requires_a_snapshot_beyond_its_shutdown_watermark() {
    let evidence = snapshot_purge_evidence(1_279, 1_279).expect("observed purge");
    prove_retained_identity_requires_snapshot(&evidence, 1_278)
        .expect("retained logs cannot cover the purged prefix");
}

#[test]
fn retained_identity_rejects_equal_or_newer_retained_logs() {
    let evidence = snapshot_purge_evidence(1_279, 1_279).expect("observed purge");
    assert!(prove_retained_identity_requires_snapshot(&evidence, 1_279).is_err());
    assert!(prove_retained_identity_requires_snapshot(&evidence, 1_280).is_err());
}

#[test]
fn retained_identity_rejects_a_purge_that_has_not_crossed_its_watermark() {
    let evidence = SnapshotPurgeEvidence {
        snapshot_index: 1_280,
        purged_index: 1_279,
    };
    assert!(prove_retained_identity_requires_snapshot(&evidence, 1_279).is_err());
}

#[test]
fn purge_evidence_pins_the_boundary_that_was_awaited() {
    let evidence = snapshot_purge_evidence(1_278, 1_278).expect("awaited purge boundary");
    assert_eq!(evidence.snapshot_index, 1_278);
    assert_eq!(evidence.purged_index, 1_278);
    assert!(snapshot_purge_evidence(1_279, 1_278).is_err());
}

#[test]
fn cross_process_timestamp_tolerance_is_bounded() {
    assert!(!timestamp_precedes_beyond_tolerance(998, 1_000));
    assert!(timestamp_precedes_beyond_tolerance(997, 1_000));
    assert!(!timestamp_follows_beyond_tolerance(1_002, 1_000));
    assert!(timestamp_follows_beyond_tolerance(1_003, 1_000));
}

#[test]
fn role_report_refuses_identity_contract_and_cycle_drift() {
    let valid = role_report(RecoveryRole::Voter, 3);
    for mutate in [
        |value: &mut TransportRecoveryRoleReport| value.execution_id = "bad/id".to_owned(),
        |value: &mut TransportRecoveryRoleReport| value.build_sha = "x".repeat(40),
        |value: &mut TransportRecoveryRoleReport| value.build_profile.clear(),
        |value: &mut TransportRecoveryRoleReport| {
            value.scope = RecoveryRoleReportScope::QualificationRole
        },
        |value: &mut TransportRecoveryRoleReport| value.resource_envelope_asserted = true,
        |value: &mut TransportRecoveryRoleReport| {
            value.resource_blocking_thread_keep_alive_millis = 10_000
        },
        |value: &mut TransportRecoveryRoleReport| value.transport.separate_writer_process = false,
        |value: &mut TransportRecoveryRoleReport| value.campaign.cycles[0].cycle = 2,
    ] {
        let mut value = valid.clone();
        mutate(&mut value);
        assert!(validate_transport_recovery_role_report(&value).is_err());
    }
}

#[test]
fn role_report_bytes_reject_unknown_top_level_and_campaign_fields() {
    for path in ["unexpected", "campaign.unexpected"] {
        let mut value = serde_json::to_value(role_report(RecoveryRole::Learner, 3))
            .expect("serialize role report");
        if path == "unexpected" {
            value["unexpected"] = serde_json::json!(true);
        } else {
            value["campaign"]["unexpected"] = serde_json::json!(true);
        }
        let bytes = serde_json::to_vec(&value).expect("encode mutated role report");
        assert!(validate_transport_recovery_role_bytes(&bytes).is_err());
    }
}

#[test]
fn assembler_requires_two_qualified_reports_from_one_execution() {
    let root = tempfile::tempdir().expect("assembly root");
    let voter_path = root.path().join("voter.json");
    let learner_path = root.path().join("learner.json");
    let output = root.path().join("combined.json");
    let build_sha = resolve_build_sha().expect("test checkout SHA");
    let mut voter = role_report(RecoveryRole::Voter, 20);
    voter.build_sha.clone_from(&build_sha);
    let mut learner = role_report(RecoveryRole::Learner, 20);
    learner.build_sha.clone_from(&build_sha);
    std::fs::write(
        &voter_path,
        serde_json::to_vec(&voter).expect("encode voter"),
    )
    .expect("write voter");
    std::fs::write(
        &learner_path,
        serde_json::to_vec(&learner).expect("encode learner"),
    )
    .expect("write learner");
    assemble_transport_recovery_reports(RecoveryAssemblePlan {
        execution_id: "test-execution-1".to_owned(),
        voter: voter_path.clone(),
        learner: learner_path.clone(),
        output: output.clone(),
    })
    .expect("assemble qualified reports");
    validate_transport_recovery_bytes(&std::fs::read(&output).expect("read artifact"))
        .expect("validate assembled canonical artifact");

    voter = role_report(RecoveryRole::Voter, 3);
    voter.build_sha = build_sha;
    std::fs::write(
        &voter_path,
        serde_json::to_vec(&voter).expect("encode smoke voter"),
    )
    .expect("write smoke voter");
    std::fs::write(&output, b"stale success").expect("seed stale output");
    assert!(assemble_transport_recovery_reports(RecoveryAssemblePlan {
        execution_id: "test-execution-1".to_owned(),
        voter: voter_path,
        learner: learner_path,
        output: output.clone(),
    })
    .is_err());
    assert!(!output.exists(), "failed assembly retained stale success");
}

#[test]
fn assembler_refuses_valid_reports_from_another_role_run_or_source() {
    let root = tempfile::tempdir().expect("assembly mismatch root");
    let voter_path = root.path().join("voter.json");
    let learner_path = root.path().join("learner.json");
    let output = root.path().join("combined.json");
    let build_sha = resolve_build_sha().expect("test checkout SHA");
    let mut voter = role_report(RecoveryRole::Voter, 20);
    voter.build_sha.clone_from(&build_sha);
    let mut learner = role_report(RecoveryRole::Learner, 20);
    learner.build_sha.clone_from(&build_sha);

    let mut wrong_execution = voter.clone();
    wrong_execution.execution_id = "other-execution".to_owned();
    let mut wrong_sha = voter.clone();
    wrong_sha.build_sha = "e".repeat(40);
    let mut wrong_role = role_report(RecoveryRole::Learner, 20);
    wrong_role.build_sha.clone_from(&build_sha);
    for (case, candidate) in [
        ("wrong execution", wrong_execution),
        ("wrong source", wrong_sha),
        ("wrong role", wrong_role),
    ] {
        std::fs::write(
            &voter_path,
            serde_json::to_vec(&candidate).expect("encode invalid pair member"),
        )
        .expect("write invalid pair member");
        std::fs::write(
            &learner_path,
            serde_json::to_vec(&learner).expect("encode learner"),
        )
        .expect("write learner");
        std::fs::write(&output, b"stale success").expect("seed stale output");
        let error = assemble_transport_recovery_reports(RecoveryAssemblePlan {
            execution_id: "test-execution-1".to_owned(),
            voter: voter_path.clone(),
            learner: learner_path.clone(),
            output: output.clone(),
        })
        .expect_err("mismatched role reports must not assemble");
        assert!(!output.exists(), "{case} retained stale output: {error:#}");
    }
}

#[test]
fn independent_role_errors_remain_attributed() {
    let voter = role_report(RecoveryRole::Voter, 3);
    let learner = role_report(RecoveryRole::Learner, 3);
    for (results, expected) in [
        (
            (Err(anyhow::anyhow!("voter cause")), Ok(learner.clone())),
            "voter transport-recovery role failed",
        ),
        (
            (Ok(voter.clone()), Err(anyhow::anyhow!("learner cause"))),
            "learner transport-recovery role failed",
        ),
    ] {
        let error = require_independent_roles(results).expect_err("one role failed");
        assert!(format!("{error:#}").contains(expected));
    }
}

#[tokio::test]
async fn voter_failure_does_not_skip_the_independent_learner_attempt() {
    let root = tempfile::tempdir().expect("sequence root");
    let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = calls.clone();
    let results = run_role_sequence(
        role_plan(RecoveryRole::Voter, root.path()),
        role_plan(RecoveryRole::Learner, root.path()),
        None,
        move |plan| {
            let observed = observed.clone();
            async move {
                observed.lock().expect("record role call").push(plan.role);
                bail!("{} injected failure", plan.role.label())
            }
        },
    )
    .await;
    assert_eq!(
        *calls.lock().expect("read role calls"),
        vec![RecoveryRole::Voter, RecoveryRole::Learner]
    );
    let error = require_independent_roles(results).expect_err("both roles failed");
    let message = format!("{error:#}");
    assert!(message.contains("voter") && message.contains("learner"));
}

#[tokio::test]
async fn external_cancellation_prevents_the_learner_attempt() {
    let root = tempfile::tempdir().expect("sequence root");
    let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = calls.clone();
    let results = run_role_sequence(
        role_plan(RecoveryRole::Voter, root.path()),
        role_plan(RecoveryRole::Learner, root.path()),
        None,
        move |plan| {
            let observed = observed.clone();
            async move {
                observed.lock().expect("record role call").push(plan.role);
                Err(anyhow::Error::new(RecoveryCancelled {
                    signal: "injected SIGTERM".to_owned(),
                }))
            }
        },
    )
    .await;
    assert_eq!(
        *calls.lock().expect("read role calls"),
        vec![RecoveryRole::Voter]
    );
    assert!(results
        .0
        .expect_err("voter cancelled")
        .is::<RecoveryCancelled>());
    assert!(results
        .1
        .expect_err("learner suppressed")
        .is::<RecoveryCancelled>());
}

#[tokio::test]
async fn latched_cancellation_between_roles_prevents_the_learner_attempt() {
    let root = tempfile::tempdir().expect("sequence root");
    let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = calls.clone();
    let (cancellation, sender) = RecoveryCancellationMonitor::test();
    let results = run_role_sequence(
        role_plan(RecoveryRole::Voter, root.path()),
        role_plan(RecoveryRole::Learner, root.path()),
        Some(&cancellation),
        move |plan| {
            let observed = observed.clone();
            let sender = sender.clone();
            async move {
                observed.lock().expect("record role call").push(plan.role);
                if plan.role == RecoveryRole::Voter {
                    sender
                        .send(Some("injected SIGTERM".to_owned()))
                        .expect("latch cancellation");
                }
                Ok(role_report(plan.role, 3))
            }
        },
    )
    .await;
    assert_eq!(
        *calls.lock().expect("read role calls"),
        vec![RecoveryRole::Voter]
    );
    assert!(results.0.is_ok());
    assert!(results
        .1
        .expect_err("learner suppressed")
        .is::<RecoveryCancelled>());
}

#[test]
fn recovery_failure_after_checkpoint_retains_completed_cycle() {
    use crate::transport_recovery_diagnostics::{
        read_complete_jsonl, CleanupSummary, RecoveryCycleCheckpoint, RecoveryDiagnosticSummary,
    };

    let root = tempfile::tempdir().expect("diagnostic root");
    let plan = role_plan(RecoveryRole::Voter, root.path());
    std::fs::create_dir(&plan.diagnostics_dir).expect("create diagnostics directory");
    let diagnostics = RecoveryDiagnostics::create(
        &plan,
        &"d".repeat(40),
        &build_profile_descriptor(),
        diagnostic_contracts(RecoveryRole::Voter),
        1,
    )
    .expect("create diagnostics");
    let evidence = role_report(RecoveryRole::Voter, 3)
        .campaign
        .cycles
        .remove(0);
    diagnostics
        .checkpoint(1, &evidence)
        .expect("durable checkpoint");
    let token = diagnostics
        .phase_start("target_install_observed", 2, None)
        .expect("recovery phase start");
    diagnostics
        .phase_end(token, &Err(anyhow::anyhow!("injected recovery failure")))
        .expect("recovery phase failure");
    diagnostics
        .record_terminal_observation(
            DiagnosticOutcome::Failed,
            Some(FailureClass::Recovery),
            Some("injected recovery failure"),
        )
        .expect("terminal observation");
    diagnostics
        .write_summary(
            DiagnosticOutcome::Failed,
            false,
            Some(FailureClass::Recovery),
            Some("injected recovery failure"),
            CleanupSummary {
                attempted: false,
                budget_millis: duration_millis(CLEANUP_BUDGET),
                registered_processes: 0,
                reaped_processes: 0,
                surviving_processes: Vec::new(),
            },
        )
        .expect("failed summary");
    let checkpoints =
        read_complete_jsonl::<RecoveryCycleCheckpoint>(&plan.diagnostics_dir.join("cycles.jsonl"))
            .expect("read checkpoints");
    assert_eq!(checkpoints.records.len(), 1);
    assert_eq!(checkpoints.records[0].cycle, 1);
    let summary: RecoveryDiagnosticSummary = serde_json::from_slice(
        &std::fs::read(plan.diagnostics_dir.join("summary.json")).expect("read diagnostic summary"),
    )
    .expect("decode diagnostic summary");
    assert_eq!(summary.completed_cycles, 1);
    assert_eq!(summary.failing_cycle, Some(2));
    assert!(!plan.output.exists());
}

#[test]
fn passing_role_report_is_not_published_when_its_summary_cannot_publish() {
    let root = tempfile::tempdir().expect("evidence root");
    let plan = role_plan(RecoveryRole::Voter, root.path());
    let diagnostics = create_test_diagnostics(&plan);
    std::fs::create_dir(plan.diagnostics_dir.join("summary.json"))
        .expect("block summary publication with a directory");
    let (cancellation, _sender) = RecoveryCancellationMonitor::test();

    let error = publish_passing_role_evidence_with(
        &role_report(RecoveryRole::Voter, 3),
        &diagnostics,
        &plan.output,
        empty_cleanup_summary(),
        &cancellation,
        publish_artifact_atomically,
    )
    .expect_err("summary failure must prevent role publication");
    assert!(format!("{error:#}").contains("diagnostic summary"));
    assert!(!plan.output.exists());
}

#[test]
fn failed_role_publication_removes_success_and_replaces_passing_summary() {
    use crate::transport_recovery_diagnostics::RecoveryDiagnosticSummary;

    let root = tempfile::tempdir().expect("evidence root");
    let plan = role_plan(RecoveryRole::Learner, root.path());
    let diagnostics = create_test_diagnostics(&plan);
    let (cancellation, _sender) = RecoveryCancellationMonitor::test();
    let error = publish_passing_role_evidence_with(
        &role_report(RecoveryRole::Learner, 3),
        &diagnostics,
        &plan.output,
        empty_cleanup_summary(),
        &cancellation,
        |output, bytes| {
            publish_artifact_atomically(output, bytes)?;
            bail!("injected directory sync failure after publication")
        },
    )
    .expect_err("role publication failure must fail the evidence pair");
    assert!(format!("{error:#}").contains("injected directory sync failure"));
    assert!(!plan.output.exists());

    let summary: RecoveryDiagnosticSummary = serde_json::from_slice(
        &std::fs::read(plan.diagnostics_dir.join("summary.json"))
            .expect("read replacement summary"),
    )
    .expect("decode replacement summary");
    assert_eq!(summary.status, DiagnosticOutcome::Failed);
    assert_eq!(summary.failure_class, Some(FailureClass::EvidenceIo));
    assert!(!summary.resource_envelope_asserted);
}

#[test]
fn cancellation_during_publication_revokes_role_and_passing_summary() {
    use crate::transport_recovery_diagnostics::RecoveryDiagnosticSummary;

    let root = tempfile::tempdir().expect("evidence root");
    let plan = role_plan(RecoveryRole::Voter, root.path());
    let diagnostics = create_test_diagnostics(&plan);
    let (cancellation, sender) = RecoveryCancellationMonitor::test();
    let error = publish_passing_role_evidence_with(
        &role_report(RecoveryRole::Voter, 3),
        &diagnostics,
        &plan.output,
        empty_cleanup_summary(),
        &cancellation,
        |output, bytes| {
            publish_artifact_atomically(output, bytes)?;
            sender
                .send(Some("injected SIGTERM".to_owned()))
                .context("latch injected cancellation")
        },
    )
    .expect_err("cancellation must revoke passing evidence");
    assert!(error.is::<RecoveryCancelled>());
    assert!(!plan.output.exists());

    let summary: RecoveryDiagnosticSummary = serde_json::from_slice(
        &std::fs::read(plan.diagnostics_dir.join("summary.json"))
            .expect("read cancellation summary"),
    )
    .expect("decode cancellation summary");
    assert_eq!(summary.status, DiagnosticOutcome::Cancelled);
    assert!(!summary.resource_envelope_asserted);
}

#[test]
fn smoke_aliases_are_bounded_and_cannot_claim_full_qualification() {
    let default = smoke_cycles(&[], RecoveryRole::Voter).expect("default voter smoke");
    assert_eq!(default, TRANSPORT_RECOVERY_DEFAULT_VOTER_SMOKE_CYCLES);
    assert_ne!(
        default, TRANSPORT_RECOVERY_CYCLES_PER_ROLE,
        "smoke success must remain distinct from full qualification"
    );
    assert_eq!(
        smoke_cycles(&[], RecoveryRole::Learner).expect("default learner smoke"),
        TRANSPORT_RECOVERY_DEFAULT_LEARNER_SMOKE_CYCLES
    );

    let requested =
        smoke_cycles(&["3".to_owned()], RecoveryRole::Voter).expect("requested smoke count");
    assert_eq!(requested, 3);
    for arguments in [
        vec!["0".to_owned()],
        vec![(TRANSPORT_RECOVERY_CYCLES_PER_ROLE + 1).to_string()],
        vec!["not-a-count".to_owned()],
        vec!["3".to_owned(), "extra".to_owned()],
    ] {
        assert!(smoke_cycles(&arguments, RecoveryRole::Voter).is_err());
    }
}

#[test]
fn recovery_writer_sql_executes_against_the_production_settings_shape() {
    let connection = rusqlite::Connection::open_in_memory().expect("open settings database");
    connection
        .execute_batch(
            "CREATE TABLE settings (\
                    key TEXT PRIMARY KEY,\
                    value TEXT NOT NULL,\
                    updated_at INTEGER NOT NULL\
                ) STRICT;",
        )
        .expect("create production settings shape");
    connection
        .execute(
            RECOVERY_WRITE_SQL,
            rusqlite::params!["recovery.key", "recovery.value", 1_i64],
        )
        .expect("execute recovery writer statement");
    let stored: (String, i64) = connection
        .query_row(
            "SELECT value, updated_at FROM settings WHERE key = 'recovery.key'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read recovery writer row");
    assert_eq!(stored, ("recovery.value".to_owned(), 1));
}

#[test]
fn retained_bytes_receive_the_same_closed_schema_and_semantic_validation() {
    let bytes = serde_json::to_vec(&artifact()).expect("serialize complete evidence");
    validate_transport_recovery_bytes(&bytes).expect("validate complete retained bytes");

    let partial = serde_json::to_vec(&serde_json::json!({
        "build_sha": "d".repeat(40),
        "cycles": []
    }))
    .expect("serialize partial evidence");
    assert!(validate_transport_recovery_bytes(&partial).is_err());
}

#[test]
fn worst_transfer_duration_covers_the_complete_source_series() {
    let mut campaign = role_campaign(RecoveryRole::Learner, TRANSPORT_RECOVERY_SMALL_IMAGE_BYTES);
    campaign.cycles[0].source_outbound.attempts = 3;
    campaign.cycles[0].source_outbound.retry_count = 1;
    campaign.cycles[0]
        .source_outbound
        .attempt_started_at_unix_ms = 2_001;
    campaign.cycles[0].source_outbound.elapsed_millis = 3_999;
    campaign.worst_durations = worst_durations(&campaign.cycles);

    assert_eq!(campaign.worst_durations.transfer_millis, 3_999);
    assert!(
        campaign.worst_durations.transfer_millis
            > campaign.cycles[0].target_inbound.transfer_millis
    );
}

#[test]
fn artifact_publication_replaces_stale_bytes_without_exposing_a_partial_result() {
    let root = tempfile::tempdir().expect("artifact publication root");
    let output = root.path().join("nested/recovery.json");
    std::fs::create_dir_all(output.parent().expect("artifact parent"))
        .expect("create stale artifact parent");
    std::fs::write(&output, b"stale evidence").expect("write stale artifact");

    prepare_artifact_output(&output).expect("clear stale artifact");
    assert!(!output.exists());
    publish_artifact_atomically(&output, b"{\"complete\":true}\n")
        .expect("publish complete artifact");

    assert_eq!(
        std::fs::read(&output).expect("read published artifact"),
        b"{\"complete\":true}\n"
    );
    assert_eq!(
        std::fs::read_dir(output.parent().expect("artifact parent"))
            .expect("list artifact directory")
            .count(),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn snapshot_publication_can_arrive_after_the_bounded_trigger_load() {
    let mut samples =
        std::collections::VecDeque::from([(None, "absent"), (Some(20), "old"), (Some(21), "new")]);
    let deadline = (tokio::time::Instant::now() + Duration::from_secs(1)).into_std();
    let result = await_snapshot_publication(Some(20), deadline, async || {
        tokio::time::sleep(Duration::from_millis(20)).await;
        Ok(samples
            .pop_front()
            .expect("only the three planned observations"))
    })
    .await
    .expect("publication may finish after the finite trigger load");
    assert_eq!(result, "new");
    assert!(
        samples.is_empty(),
        "absence and the old index cannot settle publication"
    );
}

#[tokio::test(start_paused = true)]
async fn expired_snapshot_publication_deadline_does_not_start_an_observation() {
    let mut called = false;
    let deadline = tokio::time::Instant::now().into_std();
    let result = await_snapshot_publication(Some(20), deadline, async || {
        called = true;
        Ok((Some(21), ()))
    })
    .await;
    assert!(result
        .expect_err("an expired budget cannot accept a snapshot")
        .to_string()
        .contains("deadline"));
    assert!(!called, "the old budget must not start another request");
}

#[tokio::test(start_paused = true)]
async fn snapshot_publication_observation_is_bounded_by_the_remaining_budget() {
    let start = tokio::time::Instant::now();
    let deadline = start + Duration::from_millis(50);
    let mut completed = false;
    let result = await_snapshot_publication(Some(20), deadline.into_std(), async || {
        tokio::time::sleep(Duration::from_millis(100)).await;
        completed = true;
        Ok((Some(21), ()))
    })
    .await;
    assert!(result
        .expect_err("a slow request cannot extend the absolute budget")
        .to_string()
        .contains("deadline"));
    assert!(
        !completed,
        "the owned request future must be dropped at its deadline"
    );
    assert_eq!(tokio::time::Instant::now(), deadline);
}

#[tokio::test(start_paused = true)]
async fn snapshot_publication_completion_after_the_absolute_deadline_is_refused() {
    let start = tokio::time::Instant::now();
    let deadline = start + Duration::from_millis(50);
    let result = await_snapshot_publication(Some(20), deadline.into_std(), async || {
        tokio::time::advance(Duration::from_millis(100)).await;
        Ok((Some(21), "late snapshot"))
    })
    .await;
    assert!(result
        .expect_err("a late ready value cannot settle publication")
        .to_string()
        .contains("deadline"));
    assert!(tokio::time::Instant::now() >= deadline);
}

#[tokio::test]
async fn installed_snapshot_evidence_survives_rotation_after_threshold_writes() {
    let root = tempfile::tempdir().expect("snapshot rotation fixture root");
    let source_snapshots =
        super::super::node_hiqlite_dir(root.path(), 1).join("state_machine/snapshots");
    let target_snapshots =
        super::super::node_hiqlite_dir(root.path(), TARGET_NODE).join("state_machine/snapshots");
    std::fs::create_dir_all(&source_snapshots).expect("create source snapshot fixture");
    std::fs::create_dir_all(&target_snapshots).expect("create target snapshot fixture");
    let installed_id = "00000000-0000-7000-8000-000000000001";
    let rotated_id = "00000000-0000-7000-8000-000000000002";
    std::fs::write(
        source_snapshots.join(installed_id),
        b"installed recovery snapshot",
    )
    .expect("write installed snapshot");
    std::fs::write(source_snapshots.join("current"), installed_id)
        .expect("point at installed snapshot");

    let source_snapshot = snapshot_file(root.path(), 1).expect("source evidence");
    let installed_snapshot = wait_for_installed_snapshot_file(
        root.path(),
        TARGET_NODE,
        &source_snapshot,
        Instant::now() + Duration::from_secs(2),
    );
    let rotate_snapshot = async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        std::fs::write(target_snapshots.join(installed_id), b"partial snapshot")
            .expect("write partial target snapshot");
        std::fs::write(target_snapshots.join("current"), installed_id)
            .expect("publish partial target snapshot");
        tokio::time::sleep(Duration::from_millis(30)).await;
        std::fs::write(
            target_snapshots.join(installed_id),
            b"installed recovery snapshot",
        )
        .expect("install target snapshot");
        tokio::time::sleep(Duration::from_millis(20)).await;

        let continued_writes = root.path().join("continued-writes");
        std::fs::create_dir(&continued_writes).expect("create continued-write fixture");
        for ordinal in 1..=TRANSPORT_RECOVERY_SNAPSHOT_LOGS_SINCE_LAST + 1 {
            std::fs::write(
                continued_writes.join(format!("{ordinal:04}")),
                ordinal.to_string(),
            )
            .expect("record continued write");
        }
        std::fs::write(
            target_snapshots.join(rotated_id),
            b"later snapshot after continued writes",
        )
        .expect("write rotated snapshot");
        std::fs::write(target_snapshots.join("current"), rotated_id)
            .expect("rotate current snapshot pointer");
        std::fs::remove_file(target_snapshots.join(installed_id))
            .expect("clean up superseded installed snapshot");
    };
    let (installed_snapshot, ()) = tokio::join!(installed_snapshot, rotate_snapshot);
    let installed_snapshot =
        installed_snapshot.expect("capture installed snapshot at installation");

    let current_snapshot = snapshot_file(root.path(), TARGET_NODE).expect("current evidence");
    assert_ne!(current_snapshot, source_snapshot);
    assert_eq!(installed_snapshot, source_snapshot);
    assert!(!target_snapshots.join(installed_id).exists());
}

#[test]
fn missing_cycle_is_rejected() {
    let mut value = artifact();
    value.learner.cycles.pop();
    assert!(validate_transport_recovery_artifact(&value).is_err());
}

#[test]
fn write_not_acknowledged_during_recovery_is_rejected() {
    let mut value = artifact();
    for write in &mut value.learner.cycles[0].acknowledged_writes {
        write.acknowledged_at_unix_ms = 1_500;
    }
    value.learner.cycles[0].acknowledged_write_digest =
        acknowledged_write_digest(&value.learner.cycles[0].acknowledged_writes);
    value.learner.cycles[0].target_write_digest =
        value.learner.cycles[0].acknowledged_write_digest.clone();
    assert!(validate_transport_recovery_artifact(&value).is_err());
}

#[test]
fn readiness_write_without_continuing_recovery_load_is_rejected() {
    let mut value = artifact();
    value.learner.cycles[0].acknowledged_writes.truncate(1);
    value.learner.cycles[0].acknowledged_write_digest =
        acknowledged_write_digest(&value.learner.cycles[0].acknowledged_writes);
    value.learner.cycles[0].target_write_digest =
        value.learner.cycles[0].acknowledged_write_digest.clone();
    assert!(validate_transport_recovery_artifact(&value).is_err());
}

#[test]
fn mismatched_installed_snapshot_is_rejected() {
    let mut value = artifact();
    value.voter.cycles[0].installed_snapshot.sha256 = "e".repeat(64);
    assert!(validate_transport_recovery_artifact(&value).is_err());
}

/// A socket that is not a Raft stream and is never released is named at the
/// first cycle it appears in.
#[test]
fn a_socket_leaked_every_cycle_is_rejected() {
    let mut value = artifact();
    with_node_series(&mut value.voter, 0, |cycle| {
        counts(12, 8 + u64::from(cycle), 10)
    });
    let error = validate_transport_recovery_artifact(&value).expect_err("a socket leak");
    let rendered = format!("{error:#}");
    assert!(
        rendered
            .contains("node 1 sockets outside Raft streams rose 8 -> 9 at cycle 1 (allowance 0)"),
        "{rendered}"
    );
    assert!(
        rendered.contains("node 1 sockets outside Raft streams rose 8 -> 28 at cycle 20"),
        "{rendered}"
    );
}

#[test]
fn a_thread_leaked_every_cycle_is_rejected() {
    let mut value = artifact();
    with_node_series(&mut value.learner, 3, |cycle| {
        counts(12 + u64::from(cycle), 8, 10)
    });
    let error = validate_transport_recovery_artifact(&value).expect_err("a thread leak");
    assert!(
        format!("{error:#}").contains("node 4 threads floor rose 13 -> 23"),
        "{error:#}"
    );
}

/// With Raft streams taken out, nothing outside them moves between
/// recoveries, so the check is exact at every cycle: one socket leaked from
/// any cycle, the last included, is caught, and so is one leaked for a
/// single cycle. Pool churn on the same node — streams opening and closing
/// one recovery apart — changes neither answer.
#[test]
fn a_leak_that_begins_late_in_the_campaign_is_rejected() {
    let churn = |cycle: u32| u64::from(cycle % 2 == 1);
    for onset in 1..=20_u32 {
        let mut value = artifact();
        with_node_series(&mut value.voter, 1, |cycle| {
            let open = churn(cycle);
            streams(
                counts(12, 8 + open + u64::from(cycle >= onset), 10 + 3 * open),
                open,
                3 * open,
                0,
            )
        });
        let error = validate_transport_recovery_artifact(&value)
            .expect_err("a socket leaked from any cycle");
        assert!(
            format!("{error:#}").contains(&format!(
                "node 2 sockets outside Raft streams rose 8 -> 9 at cycle {onset}"
            )),
            "leak from cycle {onset}: {error:#}"
        );

        let mut value = artifact();
        with_node_series(&mut value.voter, 1, |cycle| {
            counts(12, 8 + u64::from(cycle == onset), 10)
        });
        assert!(
            validate_transport_recovery_artifact(&value).is_err(),
            "a socket held through cycle {onset} only"
        );
    }

    let mut value = artifact();
    with_node_series(&mut value.voter, 1, |cycle| {
        let open = churn(cycle);
        streams(counts(12, 8 + open, 10 + 3 * open), open, 3 * open, 0)
    });
    validate_transport_recovery_artifact(&value).expect("pool churn is not a leak");
}

/// Fleet measurement run 10582: an idle leader rests at 19 sockets and 40
/// owned tasks, followers at 9 and 10, and every 30 to 150 s the leader's
/// idle pool opens one to three connections — a socket and three tasks on
/// each end — that close 30 s later. Run 9084's failure was that churn,
/// sampled raw. Attributed to Raft streams it is never a leak, wherever it
/// lands; one socket outside them, in the last cycle, is.
#[test]
fn pool_churn_attributed_to_raft_streams_is_not_a_leak() {
    const POOLED: [u64; 20] = [3, 0, 1, 0, 2, 0, 0, 3, 1, 0, 0, 2, 0, 1, 3, 0, 0, 1, 0, 2];
    let rest = |node: usize| if node == 0 { (19, 40, 6) } else { (9, 10, 0) };
    let sample = |node: usize, cycle: u32, leaked: u64| {
        let (sockets, tasks, in_use) = rest(node);
        let pooled = POOLED[cycle as usize - 1];
        // The leader holds every pooled stream; node 2 is the target of each.
        let open = match node {
            0 | 1 => pooled,
            _ => 0,
        };
        let base_streams = if node == 0 { 6 } else { 2 };
        streams(
            counts(17, sockets + open + leaked, tasks + 3 * open),
            base_streams + open,
            3 * (base_streams + open),
            in_use,
        )
    };
    let mut value = artifact();
    value.voter.cycles.iter_mut().for_each(|cycle| {
        for (node, record) in cycle.node_resources.iter_mut().enumerate() {
            let (sockets, tasks, in_use) = rest(node);
            let base_streams = if node == 0 { 6 } else { 2 };
            record.baseline = streams(
                counts(17, sockets, tasks),
                base_streams,
                3 * base_streams,
                in_use,
            );
        }
    });
    for node in 0..4 {
        with_node_series(&mut value.voter, node, |cycle| sample(node, cycle, 0));
    }
    validate_transport_recovery_artifact(&value).expect("pool churn is not a leak");

    let mut leaked = value.clone();
    with_node_series(&mut leaked.voter, 0, |cycle| {
        sample(0, cycle, u64::from(cycle == 20))
    });
    let error = validate_transport_recovery_artifact(&leaked).expect_err("a last-cycle leak");
    assert!(
        format!("{error:#}")
            .contains("node 1 sockets outside Raft streams rose 13 -> 14 at cycle 20"),
        "{error:#}"
    );
}

/// The trend test's null distribution is exact: the inversion counts of
/// every distinct ordering of the multiset. Distinct values give the
/// Mahonian numbers, ties give the q-binomial, and the counts sum to the
/// number of distinct orderings.
#[test]
fn the_trend_null_distribution_counts_every_ordering_exactly() {
    assert_eq!(
        inversion_distribution(&[1, 2, 3, 4]),
        vec![1, 3, 5, 6, 5, 3, 1]
    );
    // Two 8s and two 9s: the six orderings have 0,1,2,2,3,4 inversions.
    assert_eq!(inversion_distribution(&[8, 9, 8, 9]), vec![1, 1, 2, 1, 1]);
    assert_eq!(inversion_distribution(&[5; 20]), vec![1]);
    let twenty = (1..=20_u64).collect::<Vec<_>>();
    assert_eq!(
        inversion_distribution(&twenty).iter().sum::<u128>(),
        (1..=20_u128).product::<u128>()
    );

    // A constant series is never a trend, whatever the envelope says.
    assert!(!upward_trend_is_significant(&[9; 20]));
    // A strictly rising series is the one ordering with no inversions.
    assert!(upward_trend_is_significant(&twenty));
    // Each test spends half the family bound, 1/20000. Six late 9s among
    // fourteen 8s: p = 1 / C(20, 6) = 1/38760, inside; five late 9s:
    // p = 1 / C(20, 5) = 1/15504, outside.
    let late = |high: u32| {
        (1..=20_u32)
            .map(|cycle| if cycle > 20 - high { 9 } else { 8 })
            .collect::<Vec<u64>>()
    };
    assert!(upward_trend_is_significant(&late(6)));
    assert!(!upward_trend_is_significant(&late(5)));
}

/// The step test's bound is the probability that the largest values land
/// last: one sorted gap at split `s` gives `1 / C(n, s)` exactly, and the
/// common denominator divides every binomial of the row.
#[test]
fn the_step_separation_bound_is_the_chance_the_largest_values_land_last() {
    assert_eq!(binomial(20, 10), 184_756);
    for n in 1..=20 {
        let common = binomial_row_common_multiple(n);
        for k in 0..=n {
            assert_eq!(common % binomial(n, k), 0, "C({n}, {k})");
        }
    }
    let step = |at: u32, height: u64| {
        (1..=20_u32)
            .map(|cycle| 8 + if cycle >= at { height } else { 0 })
            .collect::<Vec<u64>>()
    };
    // Six cycles above the rest: 1 / C(20, 6) = 1/38760 < 1/20000.
    assert!(step_separation_is_significant(&step(15, 1)));
    // Five: 1/15504, not.
    assert!(!step_separation_is_significant(&step(16, 1)));
    // A step at cycle 8 leaves thirteen high samples, 1/C(20, 7) = 1/77520;
    // one at cycle 3 leaves eighteen, 1/C(20, 2) = 1/190.
    assert!(step_separation_is_significant(&step(8, 50)));
    assert!(!step_separation_is_significant(&step(3, 50)));
    // Overlapping halves are no step, whatever their size.
    let mut overlapping = step(11, 50);
    overlapping[2] = 100;
    assert!(!step_separation_is_significant(&overlapping));
    assert!(!step_separation_is_significant(&[9; 20]));
}

/// The measured shape: a connection per peer — one socket and three tasks —
/// open on one recovery and closed by the next, on a source with three
/// peers. It is Raft streams moving, so it is not growth. The same sockets
/// and tasks with no stream to account for them are a leak: the check no
/// longer has a drain to excuse anything with.
#[test]
fn raft_stream_churn_is_not_growth_but_unattributed_sockets_are() {
    let drain = |cycle: u32| if cycle % 2 == 1 { 3 } else { 0 };
    let mut value = artifact();
    with_node_series(&mut value.voter, 0, |cycle| {
        let open = drain(cycle);
        streams(counts(12, 8 + open, 10 + 3 * open), open, 3 * open, 0)
    });
    validate_transport_recovery_artifact(&value).expect("a drain is not a leak");
    let node = &value.voter.resource_envelopes.nodes[0];
    assert_eq!(node.opening.floor, counts(12, 8, 10));
    assert_eq!(node.opening.ceiling, streams(counts(12, 11, 19), 3, 9, 0));

    let mut value = artifact();
    with_node_series(&mut value.voter, 0, |cycle| {
        let open = drain(cycle);
        counts(12, 8 + open, 10 + 3 * open)
    });
    let error =
        validate_transport_recovery_artifact(&value).expect_err("sockets no stream accounts for");
    assert!(
        format!("{error:#}")
            .contains("node 1 sockets outside Raft streams rose 8 -> 11 at cycle 1"),
        "{error:#}"
    );
}

/// Node 1 of the voter campaign on run 1034, sample for sample: a cold
/// baseline of fourteen threads, sixteen once recoveries start, seventeen
/// from cycle ten onward, and then eleven consecutive cycles that do not
/// move. A peer's worth of Raft streams is open every third cycle or so
/// throughout.
///
/// A pool that grows twice during warmup and then stops is not a leak: a
/// leak has no last cycle. Admitting the baseline to the opening floor
/// made this campaign fail with `threads floor rose 14 -> 17`, comparing
/// steady state against a cold start rather than the campaign against
/// itself.
#[test]
fn a_warmup_step_that_plateaus_is_not_growth() {
    const THREADS: [u64; 20] = [
        16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    ];
    let high = [1_u64, 12, 13, 16, 20];
    let mut value = artifact();
    value.voter.cycles.iter_mut().for_each(|cycle| {
        cycle.node_resources[0].baseline = counts(14, 16, 31);
    });
    with_node_series(&mut value.voter, 0, |cycle| {
        let threads = THREADS[cycle as usize - 1];
        if high.contains(&u64::from(cycle)) {
            streams(counts(threads, 19, 40), 3, 9, 0)
        } else {
            counts(threads, 16, 31)
        }
    });
    validate_transport_recovery_artifact(&value)
        .expect("a warmup step that plateaus is not a leak");

    let node = &value.voter.resource_envelopes.nodes[0];
    assert_eq!(
        node.opening.floor.threads, 16,
        "the cold baseline is not the floor"
    );
    assert_eq!(node.closing.floor.threads, 17);

    // The same series with the plateau replaced by continued growth is a
    // leak, and is still caught.
    let mut value = artifact();
    value.voter.cycles.iter_mut().for_each(|cycle| {
        cycle.node_resources[0].baseline = counts(14, 16, 31);
    });
    with_node_series(&mut value.voter, 0, |cycle| {
        counts(16 + u64::from(cycle) / 3, 16, 31)
    });
    let error = validate_transport_recovery_artifact(&value)
        .expect_err("growth that never stops is a leak");
    assert!(
        format!("{error:#}").contains("node 1 threads floor rose"),
        "{error:#}"
    );
}

/// Idle blocking threads are gone before a sample, so a rise that stops is
/// threads still in use. These series, sample for sample, are from campaigns
/// that kept idle threads for 10 s; seen now, each is a leak.
#[test]
fn a_thread_rise_that_stops_is_still_a_leak() {
    let check = |series: &dyn Fn(u32) -> u64| {
        let mut value = artifact();
        value
            .voter
            .cycles
            .iter_mut()
            .for_each(|cycle| cycle.node_resources[0].baseline = counts(series(0), 8, 10));
        with_node_series(&mut value.voter, 0, |cycle| counts(series(cycle), 8, 10));
        validate_transport_recovery_artifact(&value)
    };
    for (leak, series) in [
        (
            "run 19856's voter",
            &(|cycle: u32| if cycle < 7 { 19_u64 } else { 22 }) as &dyn Fn(u32) -> u64,
        ),
        ("run 19982's voter", &|cycle| match cycle {
            0..=3 => 17_u64,
            4..=8 => 19,
            _ => 20,
        }),
        ("run 22800's voter", &|cycle| match cycle {
            0..=5 => 12_u64,
            6..=7 => 13,
            8..=10 => 14,
            _ => 15,
        }),
        ("run 22800's learner", &|cycle| match cycle {
            0 | 4 => 13_u64,
            1..=3 => 11,
            5..=17 => 14,
            _ => 18,
        }),
        ("run 23039's learner", &|cycle| match cycle {
            0..=1 => 12_u64,
            2 => 10,
            3..=17 => 13,
            _ => 14,
        }),
        ("one thread every third recovery", &|cycle| {
            17 + u64::from(cycle / 3)
        }),
    ] {
        let error = check(series).expect_err(leak);
        assert!(
            format!("{error:#}").contains("node 1 threads"),
            "{leak}: {error:#}"
        );
    }
}

/// What the sample relies on, on the runtime `main` uses: a burst's idle
/// threads are gone within one sample interval although small tasks keep
/// arriving, and a blocked one stays.
#[test]
fn idle_blocking_threads_exit_before_a_sample_and_a_blocked_one_does_not() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc, Barrier,
    };
    const BURST: usize = 6;
    const HELD: usize = RUNTIME_WORKERS + 1;
    let live = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let (started, highest, stopped) = (Arc::clone(&live), Arc::clone(&peak), Arc::clone(&live));
    let runtime = runtime_builder()
        .on_thread_start(move || {
            let now = started.fetch_add(1, Ordering::SeqCst) + 1;
            highest.fetch_max(now, Ordering::SeqCst);
        })
        .on_thread_stop(move || {
            stopped.fetch_sub(1, Ordering::SeqCst);
        })
        .build()
        .expect("runtime");
    let (release, blocked) = mpsc::channel::<()>();
    runtime.block_on(async {
        let stuck = tokio::task::spawn_blocking(move || {
            let _ = blocked.recv();
        });
        let together = Arc::new(Barrier::new(BURST));
        let burst = (0..BURST)
            .map(|_| {
                let together = Arc::clone(&together);
                tokio::task::spawn_blocking(move || {
                    together.wait();
                })
            })
            .collect::<Vec<_>>();
        for task in burst {
            task.await.expect("burst task");
        }
        // Small steady work, as the campaign's nodes do between recoveries.
        let settle = tokio::time::Instant::now() + RESOURCE_SAMPLE_INTERVAL;
        while tokio::time::Instant::now() < settle {
            tokio::task::spawn_blocking(|| ())
                .await
                .expect("small task");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(peak.load(Ordering::SeqCst) >= HELD + BURST);
        // The workers and the blocked thread stay. The steady work keeps up to
        // three more, or none when a busy host delays it.
        let settled = live.load(Ordering::SeqCst);
        assert!(
            (HELD..=HELD + 3).contains(&settled),
            "{settled} threads after a burst"
        );
        release.send(()).expect("release the blocked task");
        stuck.await.expect("blocked task");
    });
}

/// The other measured shape: thread counts wander a couple either side
/// of their floor with no recovery in flight, and the floor is not seen
/// on every cycle.
#[test]
fn thread_jitter_inside_the_allowance_is_not_growth() {
    let mut value = artifact();
    with_node_series(&mut value.learner, 3, |cycle| {
        counts(12 + [1_u64, 0, 2, 1, 1][cycle as usize % 5], 8, 10)
    });
    validate_transport_recovery_artifact(&value).expect("thread jitter is not a leak");

    // Even a closing window that never shows the floor again, and shows
    // a count the opening window never did, stays inside the allowance.
    let mut value = artifact();
    with_node_series(&mut value.learner, 3, |cycle| {
        if cycle > 10 {
            counts(12 + THREAD_ENVELOPE_ALLOWANCE, 8, 10)
        } else {
            counts(12, 8, 10)
        }
    });
    validate_transport_recovery_artifact(&value).expect("inside the thread allowance");
}

#[test]
fn a_thread_envelope_past_the_allowance_is_rejected() {
    let mut value = artifact();
    with_node_series(&mut value.learner, 3, |cycle| {
        if cycle > 10 {
            counts(12 + THREAD_ENVELOPE_ALLOWANCE + 1, 8, 10)
        } else {
            counts(12, 8, 10)
        }
    });
    assert!(validate_transport_recovery_artifact(&value).is_err());

    // One thread every third recovery lifts the closing floor by three
    // against an allowance of two; every fourth lifts it by two and sits
    // inside the allowance at both edges, and that is the fastest thread
    // leak the allowance hides.
    let mut value = artifact();
    with_node_series(&mut value.learner, 3, |cycle| {
        counts(12 + u64::from(cycle / 3), 8, 10)
    });
    let error = validate_transport_recovery_artifact(&value).expect_err("one per three");
    assert!(
        format!("{error:#}").contains("node 4 threads floor rose 12 -> 15"),
        "{error:#}"
    );
    let mut value = artifact();
    with_node_series(&mut value.learner, 3, |cycle| {
        counts(12 + u64::from(cycle / 4), 8, 10)
    });
    validate_transport_recovery_artifact(&value).expect("hidden inside the allowance");
}

/// One high sample is a verdict only where nothing is supposed to move. In
/// Raft streams it is the pool, and in threads it is jitter, so both are
/// recorded and pass; the same sample outside Raft streams is a leak, named
/// with its cycle.
#[test]
fn a_single_high_sample_in_either_window_is_recorded_not_rejected() {
    let mut value = artifact();
    value.voter.cycles[0].node_resources[0].post_quiescence = streams(counts(14, 11, 19), 3, 9, 0);
    value.voter.cycles[15].node_resources[2].post_quiescence =
        streams(counts(15, 12, 22), 4, 12, 0);
    value.voter.resource_envelopes =
        resource_envelopes(&value.voter.cycles).expect("rewritten envelopes");
    validate_transport_recovery_artifact(&value).expect("a high sample is evidence");

    let mut value = artifact();
    value.voter.cycles[15].node_resources[2].post_quiescence = counts(12, 9, 10);
    value.voter.resource_envelopes =
        resource_envelopes(&value.voter.cycles).expect("rewritten envelopes");
    let error =
        validate_transport_recovery_artifact(&value).expect_err("a socket outside Raft streams");
    assert!(
        format!("{error:#}")
            .contains("node 3 sockets outside Raft streams rose 8 -> 9 at cycle 16"),
        "{error:#}"
    );
}

/// Threads keep the envelope and the exact trend and step tests, because
/// they jitter with no recovery in flight. Three high closing samples are
/// spikes; four scattered ones lift the sustained ceiling but are not a
/// trend (p = 1/40) and are printed, not failed; the same height held over
/// the last six cycles is a leak.
#[test]
fn three_high_closing_samples_are_spikes_and_four_are_a_leak_only_as_a_trend() {
    let mut value = artifact();
    with_node_series(&mut value.voter, 0, |cycle| {
        counts(
            if [12, 15, 19].contains(&cycle) {
                15
            } else {
                12
            },
            8,
            10,
        )
    });
    validate_transport_recovery_artifact(&value).expect("three spikes");
    assert_eq!(
        value.voter.resource_envelopes.nodes[0]
            .closing
            .ceiling
            .threads,
        12
    );

    let mut value = artifact();
    with_node_series(&mut value.voter, 0, |cycle| {
        counts(
            if [12, 15, 17, 19].contains(&cycle) {
                15
            } else {
                12
            },
            8,
            10,
        )
    });
    let verdict = resource_envelope_verdict(
        &value.voter.resource_envelopes,
        &value.voter.cycles,
        ResourceEnvelopeAllowances {
            threads: THREAD_ENVELOPE_ALLOWANCE,
            sockets: SOCKET_ENVELOPE_ALLOWANCE,
            owned_async_tasks: OWNED_ASYNC_TASK_ENVELOPE_ALLOWANCE,
        },
    );
    assert!(verdict.leaks.is_empty(), "{:?}", verdict.leaks);
    assert_eq!(
        verdict.rises_within_noise,
        vec!["node 1 threads ceiling rose 12 -> 15 (allowance 2)".to_owned()]
    );
    validate_transport_recovery_artifact(&value).expect("four scattered samples");

    let mut value = artifact();
    with_node_series(&mut value.voter, 0, |cycle| {
        counts(if cycle > 14 { 15 } else { 12 }, 8, 10)
    });
    let error = validate_transport_recovery_artifact(&value).expect_err("six late samples");
    let rendered = format!("{error:#}");
    assert!(
        rendered.contains("node 1 threads ceiling rose 12 -> 15"),
        "{rendered}"
    );
    // Six of twenty at the top, last, is both a step and a trend; the trend
    // is named first.
    assert!(rendered.contains("(p < 1/10000)"), "{rendered}");
}

#[test]
fn recorded_resource_envelopes_must_match_the_cycles() {
    let mut value = artifact();
    value.learner.resource_envelopes.nodes[0]
        .closing
        .floor
        .sockets -= 1;
    assert!(validate_transport_recovery_artifact(&value).is_err());

    let mut value = artifact();
    value.learner.resource_envelopes.nodes[0]
        .opening
        .ceiling
        .sockets += 1;
    assert!(validate_transport_recovery_artifact(&value).is_err());

    let mut value = artifact();
    value.learner.resource_envelopes.opening_window_last_cycle = 15;
    assert!(validate_transport_recovery_artifact(&value).is_err());

    let mut value = artifact();
    value.learner.resource_envelopes.closing_window_samples = 11;
    assert!(validate_transport_recovery_artifact(&value).is_err());

    let mut value = artifact();
    value
        .learner
        .resource_envelopes
        .closing_ceiling_sustained_samples = 1;
    assert!(validate_transport_recovery_artifact(&value).is_err());
}

/// The envelope is computed over every cycle or not at all: a campaign
/// whose records are reordered, mislabelled or renumbered is refused by
/// the envelope itself, before any per-cycle check looks at it.
#[test]
fn an_envelope_over_incomplete_or_reordered_records_is_refused() {
    let complete = role_campaign(RecoveryRole::Voter, TRANSPORT_RECOVERY_LARGE_IMAGE_BYTES);
    assert!(resource_envelopes(&[]).is_err());

    let mut reordered = complete.clone();
    reordered.cycles[5].node_resources.swap(0, 1);
    assert!(resource_envelopes(&reordered.cycles).is_err());

    let mut short = complete.clone();
    short.cycles[5].node_resources.pop();
    assert!(resource_envelopes(&short.cycles).is_err());

    let mut renumbered = complete.clone();
    renumbered.cycles[19].cycle = 1;
    assert!(resource_envelopes(&renumbered.cycles).is_err());

    let mut mislabelled = complete;
    mislabelled.cycles[5].node_resources[3].kind = RecoveryResourceNodeKind::PersistentSourceVoter;
    assert!(resource_envelopes(&mislabelled.cycles).is_err());
}

/// The opening window is the baseline plus the first half of the cycles,
/// rounded up, for any campaign length the smoke can ask for — and the
/// envelope is a verdict only once the closing window holds the ten
/// samples the twenty-cycle campaign gives it.
#[test]
fn the_opening_window_is_the_first_half_of_the_series_rounded_up() {
    assert_eq!(opening_window_last_cycle(21), 10);
    assert_eq!(opening_window_last_cycle(4), 1);
    assert_eq!(opening_window_last_cycle(2), 0);
    assert_eq!(opening_window_last_cycle(1), 0);

    let mut campaign = role_campaign(RecoveryRole::Voter, TRANSPORT_RECOVERY_LARGE_IMAGE_BYTES);
    assert_eq!(campaign.resource_envelopes.opening_window_last_cycle, 10);
    assert_eq!(campaign.resource_envelopes.closing_window_samples, 10);
    assert!(envelope_is_asserted(&campaign.resource_envelopes));

    campaign.cycles.truncate(3);
    with_node_series(&mut campaign, 0, |cycle| {
        counts(12, 8 + u64::from(cycle), 10)
    });
    let envelopes = &campaign.resource_envelopes;
    assert_eq!(envelopes.opening_window_last_cycle, 1);
    assert_eq!(envelopes.closing_window_samples, 2);
    assert!(!envelope_is_asserted(envelopes));
    // Cycle 1 is the whole opening window, and the baseline of eight
    // sockets is not a member of it: the band is that cycle alone.
    assert_eq!(envelopes.nodes[0].opening.floor, counts(12, 9, 10));
    assert_eq!(envelopes.nodes[0].opening.ceiling, counts(12, 9, 10));
    assert_eq!(envelopes.nodes[0].closing.floor, counts(12, 10, 10));
    // Two closing samples: the sustained ceiling clamps to the lower.
    assert_eq!(envelopes.nodes[0].closing.ceiling, counts(12, 10, 10));

    for cycles in [1_usize, 2, 18] {
        let mut campaign = role_campaign(RecoveryRole::Voter, TRANSPORT_RECOVERY_LARGE_IMAGE_BYTES);
        campaign.cycles.truncate(cycles);
        let envelopes = resource_envelopes(&campaign.cycles).expect("short campaign");
        assert!(!envelope_is_asserted(&envelopes), "{cycles} cycles");
    }
    let mut campaign = role_campaign(RecoveryRole::Voter, TRANSPORT_RECOVERY_LARGE_IMAGE_BYTES);
    campaign.cycles.truncate(19);
    let envelopes = resource_envelopes(&campaign.cycles).expect("19-cycle campaign");
    assert!(envelope_is_asserted(&envelopes));
}

#[test]
fn every_persistent_source_voter_requires_resource_evidence() {
    let mut value = artifact();
    value.learner.cycles[0].node_resources.remove(1);
    assert!(validate_transport_recovery_artifact(&value).is_err());
}

#[test]
fn persistent_source_resource_baselines_cannot_be_rebased_between_cycles() {
    let mut value = artifact();
    value.learner.cycles[1].node_resources[0].baseline.threads += 1;
    assert!(validate_transport_recovery_artifact(&value).is_err());
}

#[test]
fn outbound_attempt_metrics_must_come_from_a_timed_source_observation() {
    let mut value = artifact();
    value.voter.cycles[0]
        .source_outbound
        .attempt_started_at_unix_ms = 6_000;
    assert!(validate_transport_recovery_artifact(&value).is_err());
}

#[test]
fn large_snapshot_receive_and_install_timings_cannot_be_zero() {
    let mut value = artifact();
    value.voter.cycles[0].target_inbound.install_millis = 0;
    value.voter.cycles[0]
        .target_inbound
        .install_started_at_unix_ms = 5_500;
    assert!(validate_transport_recovery_artifact(&value).is_err());
}

#[test]
fn recovery_acknowledgements_must_include_a_cadence_separated_pair() {
    let mut value = artifact();
    value.learner.cycles[0].acknowledged_writes[1].acknowledged_at_unix_ms = 2_500;
    value.learner.cycles[0].acknowledged_writes[2].acknowledged_at_unix_ms = 2_999;
    value.learner.cycles[0].acknowledged_write_digest =
        acknowledged_write_digest(&value.learner.cycles[0].acknowledged_writes);
    value.learner.cycles[0].target_write_digest =
        value.learner.cycles[0].acknowledged_write_digest.clone();
    assert!(validate_transport_recovery_artifact(&value).is_err());
}

#[test]
fn two_early_acknowledgements_cannot_hide_a_long_recovery_gap() {
    let mut value = artifact();
    let cycle = &mut value.learner.cycles[0];
    cycle.recovery_finished_at_unix_ms = 102_000;
    cycle.recovery_millis = 100_000;
    cycle.acknowledged_writes[1].acknowledged_at_unix_ms = 2_500;
    cycle.acknowledged_writes[2].acknowledged_at_unix_ms = 40_000;
    cycle.acknowledged_write_digest = acknowledged_write_digest(&cycle.acknowledged_writes);
    cycle.target_write_digest = cycle.acknowledged_write_digest.clone();
    value.finished_at_unix_ms = 103_000;
    assert!(validate_transport_recovery_artifact(&value).is_err());
}

#[test]
fn writer_must_cover_the_end_of_recovery() {
    let mut value = artifact();
    let cycle = &mut value.learner.cycles[0];
    cycle.recovery_finished_at_unix_ms = 50_000;
    cycle.recovery_millis = 48_000;
    cycle.acknowledged_write_digest = acknowledged_write_digest(&cycle.acknowledged_writes);
    cycle.target_write_digest = cycle.acknowledged_write_digest.clone();
    value.finished_at_unix_ms = 51_000;
    assert!(validate_transport_recovery_artifact(&value).is_err());
}

#[test]
fn whole_recovery_duration_cannot_exceed_the_absolute_deadline() {
    let mut value = artifact();
    value.learner.cycles[0].recovery_millis = duration_millis(RECOVERY_DEADLINE).saturating_add(1);
    assert!(validate_transport_recovery_artifact(&value).is_err());
}

fn resource_counts(
    node: u64,
    threads: u64,
    sockets: u64,
    tasks: u64,
) -> (u64, ProcessResourceCount) {
    (
        node,
        ProcessResourceCount {
            threads,
            sockets,
            owned_async_tasks: tasks,
            raft_stream_sockets: 0,
            raft_stream_async_tasks: 0,
            raft_streams_in_use: 0,
        },
    )
}

/// A sampler that has seen `samples` idle samples in a row.
fn progress(samples: usize) -> SettlingResources {
    SettlingResources {
        alike: samples,
        repeated: samples,
        ..SettlingResources::default()
    }
}

/// A recovery that never finished has to be named, because a longer
/// horizon is the wrong answer to it and the right answer to the case
/// below.
#[test]
fn an_expired_resource_wait_names_every_node_still_owning_work() {
    let current = vec![
        resource_counts(1, 10, 10, 10),
        resource_counts(3, 10, 10, 10),
    ];
    let report = describe_resource_wait(&[1, 3], &[], false, &current, None, &progress(0));
    assert!(
        report.contains("node(s) 1, 3 still owning transport work"),
        "{report}"
    );
    assert!(!report.contains("every node idle"), "{report}");

    let error = annotate_resource_wait(
        remaining_before(Instant::now(), "stable idle resource sampling")
            .expect_err("an elapsed deadline"),
        Some(&report),
    );
    let rendered = format!("{error:#}");
    assert!(
        rendered.contains("node(s) 1, 3 still owning transport work"),
        "{rendered}"
    );
}

/// A leader holds every peer's replication streams and a follower none, so
/// a node that takes over the lead mid-campaign is read against its own
/// first sample as leader, not against its follower baseline; a rise after
/// that in the new role is still a leak.
#[test]
fn a_leadership_change_is_read_in_the_new_role() {
    let leader = streams(counts(12, 14, 28), 6, 18, 6);
    let mut value = artifact();
    for cycle in &mut value.voter.cycles {
        let moved = cycle.cycle >= 9;
        for record in &mut cycle.node_resources {
            let leads = if moved {
                record.node_id == 2
            } else {
                record.node_id == 1
            };
            record.post_quiescence_leader = leads;
            record.post_quiescence = if leads {
                leader.clone()
            } else {
                counts(12, 8, 10)
            };
        }
    }
    value.voter.resource_envelopes =
        resource_envelopes(&value.voter.cycles).expect("rewritten envelopes");
    // Node 1's baseline is the fixture's follower-shaped one; give it the
    // leader's counts it had when it led at warmup.
    for cycle in &mut value.voter.cycles {
        cycle.node_resources[0].baseline = leader.clone();
    }
    value.voter.resource_envelopes =
        resource_envelopes(&value.voter.cycles).expect("rewritten envelopes");
    validate_transport_recovery_artifact(&value).expect("a leadership change is not a leak");

    let mut leaked = value.clone();
    with_node_series(&mut leaked.voter, 1, |cycle| {
        if cycle >= 9 {
            let extra = u64::from(cycle >= 15);
            streams(counts(12, 14 + extra, 28), 6, 18, 6)
        } else {
            counts(12, 8, 10)
        }
    });
    let error = validate_transport_recovery_artifact(&leaked).expect_err("a leak as leader");
    assert!(
        format!("{error:#}")
            .contains("node 2 sockets outside Raft streams rose 8 -> 9 at cycle 15"),
        "{error:#}"
    );
}

/// A Raft-stream task with no socket at rest — a supervisor that keeps
/// reconnecting after its client is gone — is neither a socket nor a task
/// outside the streams, so it is asserted on its own.
#[test]
fn a_stream_task_without_its_socket_is_a_leak() {
    let mut value = artifact();
    for cycle in &mut value.voter.cycles {
        cycle.node_resources[0].baseline = streams(counts(12, 14, 28), 6, 18, 6);
    }
    with_node_series(&mut value.voter, 0, |cycle| {
        let orphan = u64::from(cycle >= 20);
        streams(counts(12, 14, 28 + orphan), 6, 18 + orphan, 6)
    });
    let error = validate_transport_recovery_artifact(&value).expect_err("an orphaned supervisor");
    assert!(
        format!("{error:#}")
            .contains("node 1 Raft stream tasks beyond three per stream rose 0 -> 1 at cycle 20"),
        "{error:#}"
    );
}

/// The exact checks need no window, so a short campaign fails on them too;
/// only the thread envelope waits for a full closing window.
#[test]
fn a_short_campaign_fails_on_an_exact_leak() {
    let mut report = role_report(RecoveryRole::Voter, 3);
    assert!(!report.resource_envelope_asserted);
    with_node_series(&mut report.campaign, 0, |cycle| {
        counts(12, 8 + u64::from(cycle == 3), 10)
    });
    report.resource_envelope_asserted = envelope_is_asserted(&report.campaign.resource_envelopes);
    let error = validate_transport_recovery_role_report(&report).expect_err("an exact leak");
    assert!(
        format!("{error:#}").contains("sockets outside Raft streams rose 8 -> 9 at cycle 3"),
        "{error:#}"
    );
}

/// A sample that counts more in Raft streams than in the process, or that
/// does not name exactly one leader, cannot be read and is refused.
#[test]
fn inconsistent_resource_samples_are_refused() {
    for corrupt in [
        (|record: &mut RecoveryNodeResourceEvidence| {
            record.post_quiescence.raft_stream_sockets = record.post_quiescence.sockets + 1;
        }) as fn(&mut RecoveryNodeResourceEvidence),
        |record| {
            record.post_quiescence.raft_stream_async_tasks =
                record.post_quiescence.owned_async_tasks + 1
        },
        |record| {
            record.post_quiescence.raft_stream_sockets = 2;
            record.post_quiescence.raft_streams_in_use = 3;
        },
        |record| record.post_quiescence_leader = false,
    ] {
        let mut value = artifact();
        corrupt(&mut value.voter.cycles[4].node_resources[0]);
        value.voter.resource_envelopes =
            resource_envelopes(&value.voter.cycles).expect("rewritten envelopes");
        assert!(validate_transport_recovery_artifact(&value).is_err());
    }
}

/// The sampler waits for every node to name the same leader.
#[test]
fn a_sample_needs_one_agreed_leader() {
    let sample = |leader| NodeResourceSample {
        counts: counts(12, 8, 10),
        raft_connections: Vec::new(),
        raft_leader: leader,
    };
    assert_eq!(
        agreed_leader(&[(1, sample(Some(1))), (2, sample(Some(1)))]),
        Some(1)
    );
    assert_eq!(
        agreed_leader(&[(1, sample(Some(1))), (2, sample(Some(2)))]),
        None
    );
    assert_eq!(agreed_leader(&[(1, sample(None)), (2, sample(None))]), None);
    // A stale id naming no sampled node is no leader to read roles against.
    assert_eq!(
        agreed_leader(&[(1, sample(Some(7))), (2, sample(Some(7)))]),
        None
    );
    let report = describe_resource_wait(
        &[],
        &[],
        true,
        &[resource_counts(1, 10, 10, 10)],
        None,
        &progress(0),
    );
    assert_eq!(report, "the nodes to agree on one database Raft leader");
}

/// Every stream counted on one end must be counted on the other. A
/// mismatch names both ends and the group; streams to a node that was not
/// sampled have no counterpart and are not compared.
#[test]
fn raft_streams_are_paired_across_the_sampled_nodes() {
    use hiqlite::{
        RaftConnectionCount,
        RaftConnectionDirection::{Inbound, Outbound},
    };
    let count = |direction, raft_group: &str, peer_node_id, open| RaftConnectionCount {
        direction,
        raft_group: raft_group.to_owned(),
        peer_node_id,
        open,
        parked: 0,
    };
    let paired = vec![
        (
            1,
            vec![
                count(Outbound, "sqlite", 2, 3),
                count(Outbound, "cache", 2, 1),
                count(Outbound, "sqlite", 9, 4),
            ],
        ),
        (
            2,
            vec![
                count(Inbound, "cache", 1, 1),
                count(Inbound, "sqlite", 1, 3),
            ],
        ),
    ];
    assert!(unpaired_raft_streams(&paired).is_empty());

    let half_open = vec![
        (1, vec![count(Outbound, "sqlite", 2, 2)]),
        (
            2,
            vec![
                count(Inbound, "sqlite", 1, 3),
                count(Outbound, "cache", 1, 1),
            ],
        ),
    ];
    assert_eq!(
        unpaired_raft_streams(&half_open),
        vec![
            "node 1 -> node 2 sqlite: 1 outbound 2, 2 inbound 3".to_owned(),
            "node 2 -> node 1 cache: 2 outbound 1, 1 inbound 0".to_owned(),
        ]
    );
    let current = vec![resource_counts(1, 10, 10, 10)];
    let report = describe_resource_wait(
        &[],
        &unpaired_raft_streams(&half_open),
        false,
        &current,
        None,
        &progress(0),
    );
    assert!(
        report.starts_with("Raft streams open on one end only (node 1 -> node 2 sqlite"),
        "{report}"
    );
    assert!(!report.contains("every node idle"), "{report}");
}

/// Whether a longer horizon would help is decided by what moved, so the
/// report has to carry the deltas and has to say when there were none.
#[test]
fn an_unstable_resource_wait_names_what_moved_between_the_two_samples() {
    let previous = vec![
        resource_counts(1, 10, 9, 10),
        resource_counts(2, 10, 10, 10),
    ];
    let current = vec![
        resource_counts(1, 10, 10, 10),
        resource_counts(2, 10, 10, 8),
    ];
    let report = describe_resource_wait(&[], &[], false, &current, Some(&previous), &progress(1));
    assert!(report.contains("node 1 sockets 9 -> 10"), "{report}");
    assert!(
        report.contains("node 2 owned async tasks 10 -> 8"),
        "{report}"
    );
    assert!(!report.contains("node 1 threads"), "{report}");

    let settled = describe_resource_wait(&[], &[], false, &current, Some(&current), &progress(1));
    assert!(
        settled.contains("the last two samples were identical"),
        "{settled}"
    );
}

type NodeCounts = Vec<(u64, ProcessResourceCount)>;

/// Feed `(leader, samples)` to the sampler; what it settled on, and when.
fn settle(samples: &[(Option<u64>, NodeCounts)]) -> Option<(usize, NodeCounts, u64)> {
    let mut settling = SettlingResources::default();
    samples
        .iter()
        .enumerate()
        .find_map(|(index, (leader, sample))| {
            settling
                .observe(*leader, sample)
                .map(|(settled, leader)| (index + 1, settled, leader))
        })
}

#[test]
fn identical_samples_settle_at_once_on_what_they_read() {
    let at = |threads| (Some(1), vec![resource_counts(2, threads, 9, 10)]);
    // Node 2 in cycle 4 of CI run 23364 read 12, 13, 10, 10.
    assert_eq!(
        settle(&[at(12), at(13), at(10), at(10)]),
        Some((4, vec![resource_counts(2, 10, 9, 10)], 1))
    );
    // Threads that block after the first idle sample are still counted.
    assert_eq!(
        settle(&[at(10), at(13), at(13)]),
        Some((3, vec![resource_counts(2, 13, 9, 10)], 1))
    );
}

/// Node 1 flickers, so only the five-sample rule can settle these. Threads that
/// block while node 4 settles must not be hidden behind a lower, older count.
#[test]
fn threads_that_rise_while_settling_are_counted() {
    for (read, recorded) in [
        ([10, 11, 12, 13, 14], 12),
        ([13, 12, 13, 14, 15], 13),
        ([10, 11, 11, 11, 11], 11),
        ([11, 10, 11, 10, 11], 10),
    ] {
        let samples = read
            .iter()
            .zip([13, 14, 13, 14, 13])
            .map(|(&threads, flickering)| {
                let nodes = vec![
                    resource_counts(1, flickering, 19, 40),
                    resource_counts(4, threads, 8, 7),
                ];
                (Some(1), nodes)
            })
            .collect::<Vec<_>>();
        let floor = vec![
            resource_counts(1, 13, 19, 40),
            resource_counts(4, recorded, 8, 7),
        ];
        assert_eq!(settle(&samples), Some((5, floor, 1)), "{read:?}");
    }
}

/// Cycle 9 of CI run 23364: every count but threads had settled, and the
/// threads never read the same twice running on all four nodes.
#[test]
fn flickering_threads_settle_on_each_nodes_floor() {
    let at = |first, third| {
        let nodes = vec![
            resource_counts(1, first, 19, 40),
            resource_counts(3, third, 9, 10),
        ];
        (Some(1), nodes)
    };
    let samples = [at(14, 13), at(14, 12), at(13, 13), at(14, 11), at(14, 12)];
    assert_eq!(settle(&samples[..4]), None, "four samples are too few");
    assert_eq!(
        settle(&samples),
        Some((
            5,
            vec![
                resource_counts(1, 13, 19, 40),
                resource_counts(3, 11, 9, 10)
            ],
            1
        ))
    );
}

/// Threads alone are let off. A count that moved, another leader or a busy
/// sample starts again, and nothing read before it is reported.
#[test]
fn anything_but_threads_starts_the_settling_again() {
    let sample = |threads, change: fn(&mut ProcessResourceCount)| {
        let mut nodes = vec![resource_counts(1, threads, 10, 10)];
        change(&mut nodes[0].1);
        nodes
    };
    let before = (1..=4)
        .map(|threads| (Some(1), sample(threads, |_| {})))
        .collect::<Vec<_>>();
    let changes: [fn(&mut ProcessResourceCount); 5] = [
        |count| count.sockets += 1,
        |count| count.owned_async_tasks += 1,
        |count| count.raft_stream_sockets += 1,
        |count| count.raft_stream_async_tasks += 1,
        |count| count.raft_streams_in_use += 1,
    ];
    for change in changes {
        let after = sample(20, change);
        for busy_first in [false, true] {
            let mut samples = before.clone();
            samples.push(((!busy_first).then_some(1), after.clone()));
            samples.extend([(Some(1), after.clone()), (Some(1), after.clone())]);
            let settled = if busy_first { 7 } else { 6 };
            assert_eq!(settle(&samples), Some((settled, after.clone(), 1)));
        }
    }
    let idle = (Some(1), sample(1, |_| {}));
    let busy = (None, idle.1.clone());
    assert_eq!(settle(&[idle.clone(), busy, idle]), None, "a busy sample");
    let mut led_elsewhere = before.clone();
    led_elsewhere.extend((5..=6).map(|threads| (Some(2), sample(threads, |_| {}))));
    assert_eq!(settle(&led_elsewhere), None);
}

/// The case a longer horizon does fix: nothing is wrong, the machine is
/// just too loaded for two samples in a row to match.
#[test]
fn an_expired_resource_wait_that_is_only_unstable_says_exactly_that() {
    let current = vec![resource_counts(1, 10, 10, 10)];
    let report = describe_resource_wait(&[], &[], false, &current, None, &progress(1));
    assert!(report.contains("every node idle"), "{report}");
    assert!(
        report.contains(&format!(
            "1 of {RESOURCE_STABLE_SAMPLES} consecutive repeated samples and \
             1 of {RESOURCE_THREAD_FLOOR_SAMPLES} alike in all but threads"
        )),
        "{report}"
    );

    let error = annotate_resource_wait(
        remaining_before(Instant::now(), "stable idle resource sampling")
            .expect_err("an elapsed deadline"),
        None,
    );
    assert!(
        format!("{error:#}").contains("no resource sample completed inside the horizon"),
        "{error:#}"
    );
}

/// The sampler is a sample, not a verdict: a count above the warmup is
/// recorded as it stands, and the campaign asks the leak question once. An
/// owned task outside Raft streams that is never released is named at the
/// first cycle it is seen, at zero allowance.
#[test]
fn owned_async_task_growth_has_no_resource_slack() {
    assert_eq!(RESOURCE_BASELINE_WARMUP_CYCLES, 1);
    assert_eq!(OWNED_ASYNC_TASK_ENVELOPE_ALLOWANCE, 0);
    assert_eq!(SOCKET_ENVELOPE_ALLOWANCE, 0);

    let baseline = vec![resource_counts(1, 10, 10, 10)];
    let mut high = baseline.clone();
    high[0].1.owned_async_tasks += 1;
    let recorded = collect_node_resource_evidence(&baseline, 1, &high, 1)
        .expect("a high sample is recorded, not refused");
    assert_eq!(recorded[0].post_quiescence.owned_async_tasks, 11);
    assert_eq!(recorded[0].baseline.owned_async_tasks, 10);

    let mut value = artifact();
    with_node_series(&mut value.voter, 0, |cycle| {
        counts(12, 8, 10 + u64::from(cycle))
    });
    let error = validate_transport_recovery_artifact(&value).expect_err("an owned task leak");
    assert!(
        format!("{error:#}")
            .contains("node 1 owned async tasks outside Raft streams rose 10 -> 11 at cycle 1"),
        "{error:#}"
    );

    // One task from cycle 11 on is the same verdict.
    let mut value = artifact();
    with_node_series(&mut value.voter, 0, |cycle| {
        counts(12, 8, if cycle > 10 { 11 } else { 10 })
    });
    assert!(validate_transport_recovery_artifact(&value).is_err());

    // A Raft stream Raft keeps using after a recovery is a leak too: the
    // connections in use do not move between recoveries.
    let mut value = artifact();
    value.voter.cycles.iter_mut().for_each(|cycle| {
        for record in &mut cycle.node_resources {
            record.baseline = streams(counts(12, 14, 28), 6, 18, 6);
        }
    });
    with_node_series(&mut value.voter, 0, |cycle| {
        let extra = u64::from(cycle >= 18);
        streams(
            counts(12, 14 + extra, 28 + 3 * extra),
            6 + extra,
            18 + 3 * extra,
            6 + extra,
        )
    });
    let error =
        validate_transport_recovery_artifact(&value).expect_err("a stream Raft never released");
    assert!(
        format!("{error:#}").contains("node 1 Raft streams in use rose 6 -> 7 at cycle 18"),
        "{error:#}"
    );
}

#[tokio::test]
async fn writer_exit_before_readiness_fails_promptly() {
    let root = tempfile::tempdir().expect("writer readiness root");
    let child = Command::new(std::env::current_exe().expect("current test executable"))
        .args(["--exact", "transport_recovery_no_such_test"])
        .stdout(Stdio::null())
        .spawn()
        .expect("spawn short-lived writer stand-in");
    let mut writer = RecoveryWriter {
        child,
        stdout: None,
        identity: None,
    };

    let error = wait_for_writer_ready(
        &mut writer,
        &root.path().join("never-ready"),
        Duration::from_secs(2),
    )
    .await
    .expect_err("writer exit must fail readiness");
    assert!(error
        .to_string()
        .contains("exited before publishing readiness"));
}

#[tokio::test]
async fn writer_exit_after_readiness_fails_the_recovery_promptly() {
    use tokio::io::AsyncReadExt;

    let root = tempfile::tempdir().expect("writer supervisor root");
    let mut child = Command::new(std::env::current_exe().expect("current test executable"))
        .args(["--exact", "transport_recovery_no_such_test"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn short-lived writer stand-in");
    let mut stdout = child.stdout.take().expect("stand-in stdout");
    let stdout = tokio::spawn(async move {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).await?;
        Ok(bytes)
    });
    let mut writer = RecoveryWriter {
        child,
        stdout: Some(stdout),
        identity: None,
    };
    let config = RecoveryWriterConfig {
        addresses: vec!["one".into(), "two".into(), "three".into()],
        prefix: "writer-supervisor.".into(),
        ready_path: root.path().join("ready"),
        progress_path: root.path().join("progress"),
        start_path: root.path().join("start"),
        stop_path: root.path().join("stop"),
        interval_millis: WRITER_INTERVAL_MILLIS,
        max_operations: WRITER_MAX_OPERATIONS,
    };
    let error = supervise_recovery_writer(
        &mut writer,
        &config,
        1,
        Instant::now() + Duration::from_secs(2),
        std::future::pending::<Result<()>>(),
    )
    .await
    .expect_err("writer exit must fail recovery");
    assert!(error
        .to_string()
        .contains("exited before recovery completed"));
}

#[test]
fn recovery_acknowledgement_identifiers_must_be_unique() {
    let mut value = artifact();
    value.learner.cycles[0].acknowledged_writes[2].key =
        value.learner.cycles[0].acknowledged_writes[1].key.clone();
    value.learner.cycles[0].acknowledged_write_digest =
        acknowledged_write_digest(&value.learner.cycles[0].acknowledged_writes);
    value.learner.cycles[0].target_write_digest =
        value.learner.cycles[0].acknowledged_write_digest.clone();
    assert!(validate_transport_recovery_artifact(&value).is_err());
}

#[test]
fn ambiguous_write_resolution_accepts_only_the_exact_committed_value() {
    let exact = RecoveryWriteRow {
        key: "recovery.unique.000001".to_owned(),
        value: "expected".to_owned(),
    };
    assert_eq!(
        classify_recovery_write("recovery.unique.000001", "expected", &[exact])
            .expect("classify exact committed value"),
        RecoveryWriteResolution::Exact
    );
    assert_eq!(
        classify_recovery_write("recovery.unique.000001", "expected", &[])
            .expect("classify unresolved value"),
        RecoveryWriteResolution::Missing
    );
    let mismatch = RecoveryWriteRow {
        key: "recovery.unique.000001".to_owned(),
        value: "different".to_owned(),
    };
    assert!(classify_recovery_write("recovery.unique.000001", "expected", &[mismatch]).is_err());
}

#[test]
fn schema_is_closed_and_valid_draft_2020_12() {
    let schema: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../benchmarks/cluster-transport-recovery.schema.json"
    ))
    .expect("parse recovery schema");
    jsonschema::draft202012::meta::validate(&schema).expect("valid recovery meta-schema");
    let validator = jsonschema::draft202012::new(&schema).expect("compile recovery schema");
    let mut value = serde_json::to_value(artifact()).expect("serialize recovery fixture");
    value
        .as_object_mut()
        .expect("artifact object")
        .insert("invented".to_owned(), serde_json::json!(true));
    assert!(!validator.is_valid(&value));

    let role_schema: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../benchmarks/cluster-transport-recovery-role.schema.json"
    ))
    .expect("parse recovery role schema");
    jsonschema::draft202012::meta::validate(&role_schema).expect("valid recovery role meta-schema");
    let role_validator =
        jsonschema::draft202012::new(&role_schema).expect("compile recovery role schema");
    let mut role_value = serde_json::to_value(role_report(RecoveryRole::Voter, 3))
        .expect("serialize recovery role fixture");
    role_value
        .as_object_mut()
        .expect("role report object")
        .insert("invented".to_owned(), serde_json::json!(true));
    assert!(!role_validator.is_valid(&role_value));

    let valid_role =
        serde_json::to_value(role_report(RecoveryRole::Voter, 3)).expect("role fixture");
    let mut unknown_campaign = valid_role.clone();
    unknown_campaign["campaign"]["invented"] = serde_json::json!(true);
    assert!(!role_validator.is_valid(&unknown_campaign));
    let mut unknown_nested = valid_role.clone();
    unknown_nested["campaign"]["cycles"][0]["source_outbound"]["invented"] =
        serde_json::json!(true);
    assert!(!role_validator.is_valid(&unknown_nested));
    let mut missing_campaign = valid_role;
    missing_campaign["campaign"] = serde_json::json!({});
    assert!(!role_validator.is_valid(&missing_campaign));
}
