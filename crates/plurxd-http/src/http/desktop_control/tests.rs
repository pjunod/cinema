use super::*;
use crate::desktop_control::{classify_exit, validate_directory};
use plurx_core::cluster::migration::status::ReplicationMonitor;
use plurx_desktop_control::protocol::{
    ExitClass, NamedProcessV1, ProcessIdentityV1, ShutdownReceiptV1, SupervisorIdentityV1,
    SupervisorKind,
};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use tokio::net::UnixStream;
use tower::ServiceExt;

fn peer() -> Peer {
    Peer {
        uid: unsafe { libc::geteuid() },
        pid: std::process::id(),
        generation: process_generation(std::process::id()).expect("desktop control fixture"),
        connection_id: "test-held-connection".into(),
    }
}
fn control(receipts: PathBuf) -> Arc<DesktopControl> {
    let peer = peer();
    Arc::new(DesktopControl {
        native: NativeDesktopControl::fixture(
            receipts,
            ProcessIdentityV1 {
                pid: peer.pid,
                uid: peer.uid,
                start_generation: peer.generation,
                nonce: random_capability(),
            },
            SupervisorIdentityV1 {
                kind: SupervisorKind::Launchd,
                name: "com.plurx.plurxd".into(),
                invocation_id: "test".into(),
            },
        ),
        operation: tokio::sync::Mutex::new(None),
    })
}
fn context(control: Arc<DesktopControl>) -> Arc<ContextState> {
    Arc::new(ContextState {
        identity: DaemonIdentityV1 {
            schema_version: 1,
            installation_id: control.native.installation_id.clone(),
            process: control.native.process.clone(),
            node_id: "node-1".into(),
            instance_id: "instance".into(),
            version: "0.7.0".into(),
            build: "test".into(),
            browser_origin: "http://127.0.0.1:8080".into(),
            supervisor: control.native.supervisor.clone(),
            ready: true,
        },
        control,
    })
}
async fn prepared(
    fence: &crate::serving_fence::ServingFence,
    expires: u64,
) -> (Preparation, ShutdownCommitRequestV1) {
    let token = fence
        .begin_desktop_preparation_until(expires)
        .await
        .expect("desktop control fixture");
    let operation_id = uuid::Uuid::new_v4().to_string();
    let capability = random_capability();
    let generation = "topology-1".to_owned();
    let request = ShutdownCommitRequestV1 {
        schema_version: 1,
        operation_id: operation_id.clone(),
        process_nonce: "nonce".into(),
        generation: generation.clone(),
        owner_capability: capability.clone(),
    };
    (
        Preparation {
            operation_id,
            generation,
            capability,
            expires,
            token,
            owner: None,
            committed: false,
            _background_pause_expiry: None,
            peer: peer(),
        },
        request,
    )
}
fn membership(voters: usize) -> MembershipStatus {
    let nodes: Vec<_> = (1..=voters).map(|i| serde_json::json!({"node_id":format!("node-{i}"),"hostname":format!("node-{i}"),"advertised_host":"localhost","raft_id":i,"role":"voter","is_voter":true,"is_leader":i==1,"reachable":true,"last_seen_at":1,"removal_pending":false,"learner_protocol_ready":true})).collect();
    serde_json::from_value(serde_json::json!({"local_node_id":"node-1","availability":"single_node","nodes":nodes,
        "replication":{"backend":"replicated","health":"in_sync","clustered":voters>1,"last_applied_term":1,"last_applied_index":1,"checked_at":1,"explanation":"test"},
        "capacity":{"voting_nodes":voters,"voting_quorum":voters/2+1,"voting_failure_tolerance":0,"non_voting_replicas":0,"ready_read_workers":0},
        "protocol":{"active_min":1,"active_max":1,"binary_min":1,"binary_max":1,"learner_protocol_active":false,"learner_protocol_pending":[]},
        "recovery":{"required":false,"quorum_available":true,"reachable_voters":voters,"required_voters":voters/2+1,"leader_elected":true,"permanent_majority_loss_supported":false}
    })).expect("desktop control fixture")
}

#[test]
fn native_sole_voter_downtime_and_rolling_candidates_have_distinct_rules() {
    let sole = membership(1);
    assert!(topology_allowed(&sole, "node-1", false, None).is_ok());
    let multi = membership(3);
    assert!(topology_allowed(&multi, "node-1", false, None).is_err());
    assert!(topology_allowed(&multi, "node-1", true, Some("node-2")).is_err());
    assert!(topology_allowed(&multi, "node-1", true, Some("node-1")).is_ok());
    let mut learner = sole.clone();
    learner.nodes[0].is_voter = false;
    learner.capacity.non_voting_replicas = 1;
    assert!(topology_allowed(&learner, "node-1", false, None).is_err());
    let mut removed = sole.clone();
    removed.nodes[0].removal_pending = true;
    assert!(topology_allowed(&removed, "node-1", true, Some("node-1")).is_err());
    let mut recovery = sole.clone();
    recovery.recovery.required = true;
    assert!(topology_allowed(&recovery, "node-1", true, Some("node-1")).is_err());
    let mut stale = sole.clone();
    stale.replication.health = ReplicationHealth::Degraded;
    assert!(topology_allowed(&stale, "node-1", true, Some("node-1")).is_err());
    let mut sqlite = sole.clone();
    sqlite.replication.backend = ReplicationBackend::Sqlite;
    assert!(topology_allowed(&sqlite, "node-1", true, Some("node-1")).is_err());
    let mut incompatible = sole;
    incompatible.protocol.active_max = 99;
    assert!(topology_allowed(&incompatible, "node-1", true, Some("node-1")).is_err());
}

#[test]
fn generation_binds_membership_and_protocol_without_heartbeat_churn() {
    let mut status = membership(1);
    let generation = topology_generation(&status);
    status.nodes[0].last_seen_at += 100;
    status.nodes[0].active_media_sessions = 2;
    assert_eq!(generation, topology_generation(&status));
    status.nodes[0].is_voter = false;
    assert_ne!(generation, topology_generation(&status));
    status.nodes[0].is_voter = true;
    status.protocol.active_max += 1;
    assert_ne!(generation, topology_generation(&status));
}

#[tokio::test]
async fn kernel_peer_and_fresh_nonce_reject_process_generation_reuse() {
    let (one, _two) = UnixStream::pair().expect("desktop control fixture");
    let actual = Peer::from_socket(&one).expect("desktop control fixture");
    assert_eq!(actual.pid, std::process::id());
    assert_eq!(actual.uid, peer().uid);
    assert!(actual.current());
    let control = control(PathBuf::new());
    assert!(binding(&control, &actual, &control.native.process.nonce).is_ok());
    assert!(binding(&control, &actual, "old process nonce").is_err());
    let reused = Peer {
        generation: "old generation".into(),
        ..actual
    };
    assert!(binding(&control, &reused, &control.native.process.nonce).is_err());
    assert_ne!(
        control.native.process.nonce,
        super::tests::control(PathBuf::new()).native.process.nonce
    );
}

#[tokio::test]
async fn anonymous_nonowner_cannot_mutate_local_server() {
    let state = crate::http::source_actor_test_state();
    let control = control(PathBuf::new());
    let unauthorized_peer = Peer {
        uid: control.native.process.uid.saturating_add(1),
        ..peer()
    };
    let app = Router::new()
        .route(
            "/local/v1/shutdown/prepare",
            post(|| async { StatusCode::NO_CONTENT }),
        )
        .route_layer(middleware::from_fn_with_state(state.clone(), authorize))
        .layer(Extension(context(control)))
        .layer(Extension(unauthorized_peer))
        .with_state(state);
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/local/v1/shutdown/prepare")
                .body(axum::body::Body::empty())
                .expect("desktop control fixture"),
        )
        .await
        .expect("desktop control fixture");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn unix_identity_and_auth_use_one_kernel_bound_connection_and_no_tcp_route() {
    let directory = tempfile::tempdir_in(std::env::current_dir().expect("desktop control fixture"))
        .expect("desktop control fixture");
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
        .expect("desktop control fixture");
    let control = control(directory.path().to_owned());
    let state = crate::http::source_actor_test_state();
    let server = control
        .serve(state.clone(), "http://127.0.0.1:8080".into())
        .await
        .expect("desktop control fixture");
    let socket = UnixStream::connect(control.native.socket_for_test())
        .await
        .expect("desktop control fixture");
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(socket))
            .await
            .expect("desktop control fixture");
    let connection = tokio::spawn(connection);
    let response = sender
        .send_request(
            Request::builder()
                .uri("/local/v1/identity")
                .body(axum::body::Body::empty())
                .expect("desktop control fixture"),
        )
        .await
        .expect("desktop control fixture");
    assert_eq!(response.status(), StatusCode::OK);
    use http_body_util::BodyExt;
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("desktop control fixture")
        .to_bytes();
    let identity: DaemonIdentityV1 =
        serde_json::from_slice(&bytes).expect("desktop control fixture");
    assert_eq!(identity.process, control.native.process);
    assert_eq!(identity.build, crate::version::SOURCE_COMMIT);
    assert_eq!(identity.version, crate::version::SEMVER);
    let response = sender
        .send_request(
            Request::builder()
                .method("POST")
                .uri("/local/v1/shutdown/prepare")
                .header("Content-Type", "application/json")
                .body(axum::body::Body::from("{}"))
                .expect("desktop control fixture"),
        )
        .await
        .expect("desktop control fixture");
    if unsafe { libc::geteuid() } != 0 {
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    let tcp_response = crate::http::router(state)
        .oneshot(
            Request::builder()
                .uri("/local/v1/identity")
                .body(axum::body::Body::empty())
                .expect("desktop control fixture"),
        )
        .await
        .expect("desktop control fixture");
    assert_eq!(tcp_response.status(), StatusCode::NOT_FOUND);
    drop(response);
    drop(sender);
    connection
        .await
        .expect("desktop control fixture")
        .expect("desktop control fixture");
    server.finish().await.expect("desktop control fixture");
}

#[test]
fn protected_runtime_directories_reject_symlinks_and_shared_write_access() {
    let root = tempfile::tempdir_in(std::env::current_dir().expect("desktop control fixture"))
        .expect("desktop control fixture");
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))
        .expect("desktop control fixture");
    let directory = root.path().join("owned");
    std::fs::create_dir(&directory).expect("desktop control fixture");
    assert!(validate_directory(&directory, peer().uid).is_ok());
    let alias = root.path().join("alias");
    std::os::unix::fs::symlink(&directory, &alias).expect("desktop control fixture");
    assert!(validate_directory(&alias, peer().uid).is_err());
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o770))
        .expect("desktop control fixture");
    assert!(validate_directory(&directory, peer().uid).is_err());
}

#[tokio::test]
async fn final_preparation_response_cannot_authorize_after_expiry_or_owner_change() {
    let fence =
        crate::serving_fence::ServingFence::new(ReplicationMonitor::sqlite().metrics_handle());
    let (preparation, mut request) = prepared(&fence, unix_ms() + 30_000).await;
    let mut operation = Some(preparation);
    assert!(validate_preparation(&mut operation, &request, &peer()).is_ok());
    request.owner_capability = "stolen public status".into();
    assert!(validate_preparation(&mut operation, &request, &peer()).is_err());
    request.owner_capability = operation
        .as_ref()
        .expect("desktop control fixture")
        .capability
        .clone();
    let reused = Peer {
        generation: "reused PID".into(),
        ..peer()
    };
    assert!(validate_preparation(&mut operation, &request, &reused).is_err());
    let reconnected = Peer {
        connection_id: "new verified connection".into(),
        ..peer()
    };
    assert!(validate_preparation(&mut operation, &request, &reconnected).is_err());
    operation
        .as_mut()
        .expect("desktop control fixture")
        .peer
        .generation
        .clear();
    let restricted = Peer {
        generation: String::new(),
        ..peer()
    };
    assert!(validate_preparation(&mut operation, &request, &restricted).is_ok());
    let restricted_reconnect = Peer {
        connection_id: "another restricted connection".into(),
        ..restricted.clone()
    };
    assert!(validate_preparation(&mut operation, &request, &restricted_reconnect).is_err());
    operation.as_mut().expect("desktop control fixture").expires = unix_ms() - 1;
    assert_eq!(
        validate_preparation(&mut operation, &request, &restricted)
            .err()
            .expect("desktop control fixture")
            .0,
        StatusCode::GONE
    );
    // The original owner can still cancel a timed-out preparation.
    assert!(owned_preparation(&mut operation, &request, &restricted).is_ok());
    assert!(owned_preparation(&mut operation, &request, &restricted_reconnect).is_err());
}

#[tokio::test]
async fn unknown_or_sqlite_recovery_never_enters_native_downtime() {
    let mut state = crate::http::source_actor_test_state();
    assert!(current_topology(&state).await.is_err());
    assert!(state.cluster.operations().native_desktop_outage().is_none());
    // Startup composes this Local facade without a native storage proof
    // when a configured clustered store selects SQLite recovery.
    state.cluster = crate::cluster::Cluster::local();
    let control = control(PathBuf::new());
    let result = prepare_owned(
        state.clone(),
        context(Arc::clone(&control)),
        peer(),
        ShutdownPrepareRequestV1 {
            schema_version: 1,
            operation_id: uuid::Uuid::new_v4().to_string(),
            operation: Operation::Upgrade,
            process_nonce: control.native.process.nonce.clone(),
            confirm_interruption: true,
            target_version: Some("0.11.0".into()),
        },
    )
    .await;
    assert!(result.is_err());
    assert!(state.cluster.try_restart_admission().await.is_some());
    assert!(!state.shutdown.is_cancelled());
}

/// A real one-voter replicated store with its passive metrics sampler
/// and serving monitor running, proven ready to serve.
struct RealSoleVoter {
    root: tempfile::TempDir,
    state: AppState,
    selected: plurx_core::cluster::migration::SelectedStore,
    observation: Arc<crate::StartupObservationHttp>,
    stop: CancellationToken,
    metrics: tokio::task::JoinHandle<()>,
    serving: tokio::task::JoinHandle<()>,
}

impl RealSoleVoter {
    async fn start(configured: bool) -> Self {
        let root = tempfile::tempdir_in(std::env::current_dir().expect("desktop control fixture"))
            .expect("desktop control fixture");
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))
            .expect("desktop control fixture");
        let data_dir = root.path().join("data");
        std::fs::create_dir_all(&data_dir).expect("desktop control fixture");
        let (config, http) = crate::owned_loopback_config(&data_dir);
        drop(
            plurx_core::store::SqliteStore::open(&config.storage.data_dir.join("plurx.db"))
                .expect("desktop control fixture"),
        );
        let observation = Arc::new(
            crate::StartupObservationHttp::from_std_listener(http)
                .expect("desktop control fixture"),
        );
        let selected = Box::pin(
            plurx_core::cluster::migration::select_daemon_store_observing(
                &config,
                Some(&crate::cluster::StartupClockAdapter(observation.as_ref())),
            ),
        )
        .await
        .expect("desktop control fixture");
        assert!(matches!(
            selected.backend,
            plurx_core::cluster::migration::SelectedBackend::Replicated
        ));
        let store = &selected.store;
        if configured {
            store
                .create_user("native-admin", "synthetic test hash", true)
                .await
                .expect("desktop control fixture");
        }
        let mut state = AppState::from_selected_store_for_test(
            &config,
            &selected,
            crate::create_dirs_for_config(&config).expect("desktop control fixture"),
        );
        state.clock_observer = observation.observer().await.expect("startup clock owner");
        state
            .cluster
            .test_membership()
            .heartbeat()
            .await
            .expect("desktop control fixture");
        let stop = CancellationToken::new();
        let metrics = tokio::spawn(
            state
                .cluster
                .test_replication()
                .clone()
                .passive_metrics_loop(stop.clone().cancelled_owned()),
        );
        let serving = tokio::spawn(
            state
                .cluster
                .test_fence()
                .clone()
                .monitor_loop(stop.clone()),
        );
        tokio::time::timeout(Duration::from_secs(8), async {
            while !state.cluster.test_fence().is_ready() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("fresh sole-voter serving proof");
        Self {
            root,
            state,
            selected,
            observation,
            stop,
            metrics,
            serving,
        }
    }

    async fn close(self) -> tempfile::TempDir {
        self.stop.cancel();
        self.metrics.await.expect("desktop control fixture");
        self.serving.await.expect("desktop control fixture");
        self.observation.stop_and_drain().await;
        self.selected
            .shutdown()
            .await
            .expect("desktop control fixture");
        self.root
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_upgrade_pauses_background_and_waits_for_an_existing_admission() {
    let voter = Box::pin(RealSoleVoter::start(true)).await;
    let state = voter.state.clone();
    let control = control(voter.root.path().to_owned());
    let context = context(Arc::clone(&control));
    let admission = state
        .cluster
        .try_restart_admission()
        .await
        .expect("existing work");
    let request = ShutdownPrepareRequestV1 {
        schema_version: 1,
        operation_id: uuid::Uuid::new_v4().to_string(),
        operation: Operation::Upgrade,
        process_nonce: control.native.process.nonce.clone(),
        confirm_interruption: true,
        target_version: Some("0.11.0".into()),
    };
    let native_peer = peer();
    let mut preparation = Box::pin(prepare_owned(
        state.clone(),
        Arc::clone(&context),
        native_peer.clone(),
        request,
    ));
    let admissions = state.transcode.admissions();
    tokio::select! {
        result = &mut preparation => panic!("upgrade completed with work still admitted: {:?}", result.err().map(|error| error.2)),
        () = async {
            tokio::time::timeout(Duration::from_secs(8), async {
                while !admissions.background_paused() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.expect("upgrade pause was announced");
        } => {}
    }
    assert!(state.cluster.try_restart_admission().await.is_none());
    drop(admission);

    let Json(prepared) = tokio::time::timeout(Duration::from_secs(8), preparation)
        .await
        .expect("upgrade resumed automatically")
        .unwrap_or_else(|error| panic!("upgrade preparation: {}", error.2));
    assert!(admissions.background_paused());
    let cancelled = cancel(
        State(state.clone()),
        Extension(context),
        Extension(native_peer),
        Ok(Json(ShutdownCommitRequestV1 {
            schema_version: 1,
            operation_id: prepared.operation_id,
            process_nonce: prepared.process_nonce,
            generation: prepared.generation,
            owner_capability: prepared.owner_capability,
        })),
    )
    .await;
    assert!(cancelled.is_ok());
    tokio::time::timeout(Duration::from_secs(2), async {
        while admissions.background_paused()
            || state.cluster.try_restart_admission().await.is_none()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cancelling reopens background admission");
    assert!(state.cluster.try_restart_admission().await.is_some());
    drop(state);
    let _root = Box::pin(voter.close()).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_sqlite_upgrade_drains_and_writes_a_clean_receipt() {
    let root = tempfile::tempdir_in(std::env::current_dir().expect("fixture working directory"))
        .expect("fixture root");
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))
        .expect("protect fixture");
    let mut config = plurx_core::config::Config::default();
    config.storage.data_dir = root.path().join("data");
    config.cluster.credential_key_file = root.path().join("credentials.key");
    // The daemon's native startup path, without its storage-mode selection.
    let handle = plurx_core::storage::open_native_store(&config)
        .await
        .expect("native SQLite startup");
    handle
        .store
        .create_user("native-admin", "synthetic test hash", true)
        .await
        .expect("configured installation");
    let state = crate::build_state(
        &config,
        handle.identity.node_id.clone(),
        handle.identity.instance_id.clone(),
        Arc::clone(&handle.credential_key),
        Some(crate::backup::BackupSource::Native {
            sqlite: Arc::clone(&handle.sqlite),
            identity: handle.identity.clone(),
        }),
        crate::cluster::ClusterParts::native(&handle),
        plurx_core::store::CatalogueReader::authority(Arc::clone(&handle.store)),
        plurx_core::store::AppliedView::authority(Arc::clone(&handle.store)),
        Arc::clone(&handle.store),
        crate::create_dirs_for_config(&config).expect("native directories"),
        Default::default(),
        Default::default(),
        crate::logbuf::LogBuffers {
            general: Arc::new(crate::logbuf::LogBuffer::new(32)),
            cluster: Arc::new(crate::logbuf::LogBuffer::new(32)),
            sharing: Arc::new(crate::logbuf::LogBuffer::new(32)),
        },
        None,
    );
    assert!(current_topology(&state).await.is_err());
    let admission = state
        .cluster
        .try_restart_admission()
        .await
        .expect("existing work");
    let control = control(root.path().to_owned());
    let context = context(Arc::clone(&control));
    let peer = peer();
    let request = ShutdownPrepareRequestV1 {
        schema_version: 1,
        operation_id: uuid::Uuid::new_v4().to_string(),
        operation: Operation::Upgrade,
        process_nonce: control.native.process.nonce.clone(),
        confirm_interruption: true,
        target_version: Some("0.11.0".into()),
    };
    let mut preparation = Box::pin(prepare_owned(
        state.clone(),
        Arc::clone(&context),
        peer.clone(),
        request,
    ));
    let admissions = state.transcode.admissions();
    tokio::select! {
        result = &mut preparation => panic!(
            "SQLite upgrade preparation returned before draining: {:?}",
            result.err().map(|error| error.2)
        ),
        () = async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !admissions.background_paused() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.expect("native upgrade paused background work");
        } => {}
    }
    assert!(state.cluster.try_restart_admission().await.is_none());
    // An accepted write outlasts the interactive inventory limit. The upgrade
    // waits for it within its own drain budget instead of refusing.
    let blocker = rusqlite::Connection::open(config.storage.data_dir.join("plurx.db"))
        .expect("second database connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE")
        .expect("hold the database write lock");
    let mut slow_write = Box::pin(state.store.put_setting("upgrade.slow", "landed"));
    tokio::select! {
        biased;
        _ = &mut slow_write => panic!("the write lock is held"),
        () = std::future::ready(()) => {}
    }
    let release = tokio::spawn(async move {
        tokio::time::sleep(NATIVE_OUTAGE_INVENTORY_TIMEOUT + Duration::from_secs(2)).await;
        blocker.execute_batch("ROLLBACK").expect("release the lock");
    });
    drop(admission);
    let Json(prepared) = tokio::time::timeout(Duration::from_secs(30), preparation)
        .await
        .expect("native upgrade drain")
        .unwrap_or_else(|error| panic!("native shutdown preparation: {}", error.2));
    release.await.expect("lock holder");
    // Whether it landed or spent its busy timeout, it has settled.
    let _ = slow_write.await;
    let expected_generation = format!(
        "native:{}",
        state.cluster.native_source_boot().expect("native boot")
    );
    assert_eq!(prepared.generation, expected_generation);
    let commit = || ShutdownCommitRequestV1 {
        schema_version: 1,
        operation_id: prepared.operation_id.clone(),
        process_nonce: prepared.process_nonce.clone(),
        generation: prepared.generation.clone(),
        owner_capability: prepared.owner_capability.clone(),
    };
    let receipt_path = root.path().join(format!("{}.json", prepared.operation_id));
    let foreign = Peer {
        connection_id: "different connection".into(),
        ..peer.clone()
    };
    assert!(
        commit_owned(state.clone(), Arc::clone(&context), foreign, commit())
            .await
            .is_err()
    );
    assert!(!state.shutdown.is_cancelled());
    let Json(committed) = commit_owned(state.clone(), context, peer, commit())
        .await
        .unwrap_or_else(|error| panic!("native shutdown commitment: {}", error.2));
    assert!(committed.committed);
    assert!(state.shutdown.is_cancelled());
    assert!(!receipt_path.exists());
    control.record_http_drain(true);
    handle.sqlite.close().await.expect("actual SQLite close");
    assert!(state.store.count_users().await.is_err());
    control
        .finish(true, ChildrenReapedV1::default())
        .await
        .expect("durable clean receipt");
    let receipt: ShutdownReceiptV1 =
        serde_json::from_slice(&std::fs::read(receipt_path).expect("read receipt"))
            .expect("valid shutdown receipt");
    assert_eq!(receipt.exit_class, ExitClass::Clean);
    assert_eq!(receipt.process, control.native.process);
    assert_eq!(receipt.generation, expected_generation);
}

#[test]
fn upgrade_drain_reports_admission_and_native_cleanup_blockers() {
    let drain = RestartDrainStatus {
        new_admissions_blocked: true,
        admissions_in_flight: 2,
        expires_at_unix_ms: None,
        drained: false,
    };
    let error = drain_blocker(
        LocalMediaSessions {
            recordings: 2,
            ..LocalMediaSessions::default()
        },
        OwnedWorkInventory::Unknown {
            reason: OwnedWorkUnknown::NativeCleanupUncertain {
                collector_dropped: false,
                leader_reap_failed: true,
                pipe_drain_failed: false,
                runtime_unavailable: false,
            },
        },
        drain,
    );
    assert!(error.2.contains("2 recordings"));
    assert!(error.2.contains("2 server requests or background jobs"));
    assert!(error
        .2
        .contains("a native media subprocess could not be reaped"));

    let error = drain_blocker(
        LocalMediaSessions::default(),
        OwnedWorkInventory::Known {
            counts: crate::serving_fence::OwnedWorkCounts {
                live_tv_unreaped_processes: 1,
                ..Default::default()
            },
        },
        drain,
    );
    assert!(error.2.contains("1 ended live TV processes still stopping"));
    assert!(!error.2.contains("live TV streams"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_uninitialized_and_configured_sole_voter_commit_real_replicated_store() {
    for configured in [false, true] {
        // The real activation future exceeds the default test stack.
        let voter = Box::pin(RealSoleVoter::start(configured)).await;
        let state = voter.state.clone();
        let control = control(voter.root.path().to_owned());
        let context = context(Arc::clone(&control));
        #[cfg(target_os = "linux")]
        let native_peer = Peer { uid: 0, ..peer() };
        #[cfg(target_os = "macos")]
        let native_peer = peer();
        let request = ShutdownPrepareRequestV1 {
            schema_version: 1,
            operation_id: uuid::Uuid::new_v4().to_string(),
            operation: Operation::Restart,
            process_nonce: control.native.process.nonce.clone(),
            confirm_interruption: true,
            target_version: None,
        };
        let mut prepared = match Box::pin(prepare_owned(
            state.clone(),
            Arc::clone(&context),
            native_peer.clone(),
            request,
        ))
        .await
        {
            Ok(Json(prepared)) => prepared,
            Err(error) => panic!("real sole-voter preparation: {}", error.2),
        };
        let commit_request = |prepared: &ShutdownPreparedV1| ShutdownCommitRequestV1 {
            schema_version: 1,
            operation_id: prepared.operation_id.clone(),
            process_nonce: prepared.process_nonce.clone(),
            generation: prepared.generation.clone(),
            owner_capability: prepared.owner_capability.clone(),
        };
        if configured {
            let stale_token = context
                .control
                .operation
                .lock()
                .await
                .as_ref()
                .expect("real retained preparation")
                .token;
            assert!(matches!(
                state
                    .cluster
                    .operations()
                    .release_restart_claim(&state.node_id)
                    .await,
                Ok(plurx_core::cluster::membership::ClusterOperationCleanupOutcome::Confirmed)
            ));
            {
                let operation = context.control.operation.lock().await;
                let original = operation.as_ref().expect("real retained preparation");
                let Some(ShutdownOwner::Replicated(lease)) = &original.owner else {
                    panic!("real retained lease");
                };
                // The token is still current, so this refusal comes from
                // reasserting the exactly released durable claim.
                let error = cluster_operations::require_adaptive_outage_zero(
                    &state,
                    lease.claim(),
                    original.token,
                )
                .await
                .expect_err("a released claim cannot authorize zero");
                assert!(
                    matches!(
                        &error,
                        crate::http::error::ApiError::Typed {
                            status: StatusCode::CONFLICT,
                            code,
                            ..
                        } if *code
                            == plurx_core::cluster::membership::MembershipError::ClusterOperationPending.code()
                    ),
                    "released claim refusal: {error:?}"
                );
            }
            // The original prepared response and live local token cannot
            // authorize final commitment after its exact durable release.
            assert!(commit_owned(
                state.clone(),
                Arc::clone(&context),
                native_peer.clone(),
                commit_request(&prepared),
            )
            .await
            .is_err());
            assert!(!state.shutdown.is_cancelled());
            assert!(
                state
                    .cluster
                    .operations()
                    .outage_is_current(stale_token)
                    .await
            );
            if let Err(error) = cancel(
                State(state.clone()),
                Extension(Arc::clone(&context)),
                Extension(native_peer.clone()),
                Ok(Json(commit_request(&prepared))),
            )
            .await
            {
                panic!("cancelling released real preparation: {}", error.2);
            }
            prepared = match prepare_owned(
                state.clone(),
                Arc::clone(&context),
                native_peer.clone(),
                ShutdownPrepareRequestV1 {
                    schema_version: 1,
                    operation_id: uuid::Uuid::new_v4().to_string(),
                    operation: Operation::Restart,
                    process_nonce: control.native.process.nonce.clone(),
                    confirm_interruption: true,
                    target_version: None,
                },
            )
            .await
            {
                Ok(Json(prepared)) => prepared,
                Err(error) => {
                    panic!("real preparation after exact cancellation: {}", error.2)
                }
            };
            let operation = context.control.operation.lock().await;
            let replacement = operation.as_ref().expect("real replacement preparation");
            let Some(ShutdownOwner::Replicated(lease)) = &replacement.owner else {
                panic!("real replacement lease");
            };
            // This token came from the actual earlier owner, not a
            // fabricated generation. The replacement must reject it.
            let error = cluster_operations::require_adaptive_outage_zero(
                &state,
                lease.claim(),
                stale_token,
            )
            .await
            .expect_err("a superseded token cannot authorize zero");
            assert!(
                matches!(
                    &error,
                    crate::http::error::ApiError::Typed {
                        status: StatusCode::CONFLICT,
                        code: "restart_preparation_expired",
                        ..
                    }
                ),
                "superseded token refusal: {error:?}"
            );
            assert!(
                state
                    .cluster
                    .operations()
                    .outage_is_current(replacement.token)
                    .await
            );
            assert!(!state.shutdown.is_cancelled());
        }
        let commit = commit_request(&prepared);
        let operation_id = commit.operation_id.clone();
        let committed =
            match Box::pin(commit_owned(state.clone(), context, native_peer, commit)).await {
                Ok(Json(committed)) => committed,
                Err(error) => panic!("real sole-voter commit: {}", error.2),
            };
        assert!(committed.committed);
        assert!(state.shutdown.is_cancelled());
        assert!(state
            .cluster
            .test_fence()
            .try_restart_admission()
            .await
            .is_none());
        // Closing the controller leaves the committed daemon owner alive.
        let root = Box::pin(voter.close()).await;
        control.record_http_drain(true);
        control
            .finish(true, ChildrenReapedV1::default())
            .await
            .expect("desktop control fixture");
        let receipt: ShutdownReceiptV1 = serde_json::from_slice(
            &std::fs::read(root.path().join(format!("{operation_id}.json")))
                .expect("desktop control fixture"),
        )
        .expect("desktop control fixture");
        assert_eq!(receipt.exit_class, ExitClass::Clean);
    }
}

/// openraft answers a write before it republishes `last_applied`. A
/// sole voter read straight after its own write (the order `commit_owned`
/// uses after reasserting its lease) or during its writes must still be
/// in sync: entries the state machine is applying are not replication lag.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sole_voter_stays_in_sync_through_its_own_replicated_writes() {
    const WRITES: usize = 200;
    let voter = Box::pin(RealSoleVoter::start(true)).await;
    let state = &voter.state;
    let done = CancellationToken::new();
    // One task: while the writer awaits each Raft write, the reader samples
    // with that entry in flight; the Raft core runs on the other worker.
    let writes = async {
        let _done = done.clone().drop_guard();
        for round in 0..WRITES {
            state
                .store
                .put_setting("desktop-control-in-sync-regression", &round.to_string())
                .await
                .expect("real replicated write");
            let status = state.cluster.replication_status().await;
            assert_eq!(
                status.health,
                ReplicationHealth::InSync,
                "read after write {round}: {}",
                status.explanation
            );
        }
    };
    let reads = async {
        let mut concurrent_reads = 0_usize;
        while !done.is_cancelled() {
            let status = state.cluster.replication_status().await;
            assert_eq!(
                status.health,
                ReplicationHealth::InSync,
                "read during writes: {}",
                status.explanation
            );
            concurrent_reads += 1;
            tokio::task::yield_now().await;
        }
        concurrent_reads
    };
    let ((), concurrent_reads) = tokio::join!(writes, reads);
    assert!(concurrent_reads > 0);
    voter.close().await;
}

#[test]
fn failed_http_drain_and_store_close_are_never_clean_exit_authority() {
    assert_eq!(classify_exit(true, true), ExitClass::Clean);
    assert_eq!(classify_exit(false, true), ExitClass::DrainFailed);
    assert_eq!(classify_exit(true, false), ExitClass::StoreFailed);
    assert_eq!(classify_exit(false, false), ExitClass::Unclean);
}

#[tokio::test]
async fn committed_shutdown_writes_exact_durable_receipt_only_after_store_close() {
    // HOME is private on native installs; temporary test roots are often
    // below a system-writable /tmp and deliberately fail path policy.
    // Use the test-owned working directory, whose ancestors are protected.
    let dir = tempfile::tempdir_in(std::env::current_dir().expect("desktop control fixture"))
        .expect("desktop control fixture");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
        .expect("desktop control fixture");
    let control = control(dir.path().to_owned());
    let fence =
        crate::serving_fence::ServingFence::new(ReplicationMonitor::sqlite().metrics_handle());
    let (mut preparation, _) = prepared(&fence, unix_ms() + 30_000).await;
    preparation.committed = true;
    let operation_id = preparation.operation_id.clone();
    *control.operation.lock().await = Some(preparation);
    control.record_http_drain(true);
    control
        .finish(true, ChildrenReapedV1::default())
        .await
        .expect("desktop control fixture");
    let receipt: ShutdownReceiptV1 = serde_json::from_slice(
        &std::fs::read(dir.path().join(format!("{operation_id}.json")))
            .expect("desktop control fixture"),
    )
    .expect("desktop control fixture");
    assert_eq!(receipt.process, control.native.process);
    assert_eq!(receipt.exit_class, ExitClass::Clean);
    // Older controllers parse every clean receipt: no new field in it.
    assert_eq!(receipt.children_reaped, None);
    assert!(control
        .finish(false, ChildrenReapedV1::default())
        .await
        .is_err());
    let read = || -> ShutdownReceiptV1 {
        serde_json::from_slice(
            &std::fs::read(dir.path().join(format!("{operation_id}.json")))
                .expect("desktop control fixture"),
        )
        .expect("desktop control fixture")
    };
    assert_eq!(read().exit_class, ExitClass::StoreFailed);
    // A child that outlived the reap makes an otherwise clean exit unclean,
    // and the receipt names it for the installer's refusal.
    let survivor = ChildrenReapedV1 {
        ended: 1,
        survivors: vec![NamedProcessV1 {
            pid: 4012,
            name: "ffmpeg".into(),
        }],
    };
    assert!(control.finish(true, survivor.clone()).await.is_err());
    let receipt = read();
    assert_eq!(receipt.exit_class, ExitClass::Unclean);
    assert_eq!(receipt.children_reaped, Some(survivor));
}
