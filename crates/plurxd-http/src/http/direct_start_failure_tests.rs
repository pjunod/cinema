//! The real direct factory owns R before its original native open. A missing
//! file after that synchronous factory handoff is not an uninvoked factory.
use super::*;
use crate::transcode::source_actor::SourceFactoryIngressFixture;
use plurx_core::sharing_source_sessions::{
    SourceClaimOutcome, SourceIntentRead, SourceReleaseOutcome, SourceSessionRequest,
    SourceWriteAuthorityRead,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// Current-thread scheduling is essential here: the actual factory has no
/// await after spawning its worker, so this synchronous rename wins before
/// that worker's first poll. No native result or close proof is injected.
#[tokio::test]
async fn direct_unpublished_open_failure_returns_original_ticket_and_releases_own_r() {
    eprintln!("Direct unpublished fixture: before original fixture future construction");
    let fixture =
        super::super::real_source_start_fixture_with(super::super::SourceFixtureMode::Direct, None)
            .await;
    eprintln!("Direct unpublished fixture: original fixture returned");
    let state = Arc::clone(&fixture.state);
    let manager = Arc::clone(&state.transcode);
    let value: serde_json::Value =
        serde_json::from_slice(&fixture.request).expect("original complete direct request");
    let session: crate::http::hls::CreateSession =
        serde_json::from_value(value["session"].clone()).expect("actual direct session recipe");
    let request_id = session
        .request_id
        .clone()
        .expect("actual direct request identity");
    eprintln!("Direct unpublished fixture: before actual Direct preparation");
    let prepared =
        prepare_source_direct(&state, &fixture.headers, fixture.reference.clone(), session)
            .await
            .expect("actual current direct decision/preparation");
    eprintln!("Direct unpublished fixture: actual Direct preparation returned");
    let mut prepared = PreparedSourceStart::Direct(Box::new(prepared));
    let (credential_hash, grant) =
        super::super::current_reference(&state, &fixture.headers, &fixture.reference)
            .await
            .expect("actual current Source grant");
    assert_eq!(grant, fixture.grant);
    let now = crate::state::clock_ms();
    let SourceIntentRead::Ready(intent) = state
        .store
        .prepare_source_session_intent(
            SourceSessionRequest {
                principal: prepared.principal().clone(),
                request_id,
                request_fingerprint: prepared.fingerprint().to_owned(),
                playback_id: prepared.playback_id().to_owned(),
                incarnation_id: uuid::Uuid::new_v4(),
                ingress_registry_boot_id: state.sharing.accepted_drivers.boot_id(),
                now_ms: now,
                claim_expires_at_ms: now + 60_000,
                credential_hash,
                item_id: fixture.reference.item_id.clone(),
                file_id: fixture.reference.file_id.clone(),
                file_revision: fixture.reference.revision.clone(),
            },
            &state.sharing.key,
        )
        .await
        .expect("actual Source direct intent")
    else {
        panic!("real direct intent refused");
    };
    let members = state
        .cluster
        .source_members()
        .observe()
        .await
        .expect("actual claim members")
        .expect("actual claim floor");
    let SourceClaimOutcome::Acquired(binding) = state
        .store
        .claim_source_media_session(&intent, &members)
        .await
        .expect("actual Source direct claim")
    else {
        panic!("actual direct claim not acquired");
    };
    prepared
        .bind_invocation(&binding, crate::http::hls::SourceCopyPresentation::FullVod)
        .expect("actual complete invocation binding");
    let assignment = state
        .store
        .assign_source_dispatch(&binding, &state.sharing.key, &members)
        .await
        .expect("actual direct dispatch")
        .expect("actual assigned Source worker");
    let ingress = Box::pin(SourceFactoryIngressFixture::new(
        Arc::clone(&state),
        &assignment,
    ))
    .await;
    let permission = ingress.permission().await;
    let members = state
        .cluster
        .source_members()
        .observe()
        .await
        .expect("actual factory members")
        .expect("actual factory floor");
    let SourceWriteAuthorityRead::Ready(activation) = state
        .store
        .prepare_source_activation_authority(&assignment, &state.sharing.key, &members)
        .await
        .expect("actual direct activation authority")
    else {
        panic!("actual activation authority refused");
    };
    let PreparedSourceStart::Direct(prepared) = prepared else {
        panic!("fixture must keep its actual direct decision");
    };
    let original_path = prepared.source_path_for_test().to_owned();
    let missing_path = original_path.with_extension("unpublished-original");
    let runtime = state
        .resource_runtime
        .as_ref()
        .expect("real direct runtime");
    assert_eq!(
        runtime
            .accounting()
            .expect("real pre-factory accounting")
            .used,
        plurx_core::adaptive_resources::ResourceVector::default()
    );
    eprintln!("Direct unpublished fixture: before original Direct factory");
    let actor = manager
        .start_source_direct_worker(
            crate::http::transcode_deps::shared(&state),
            assignment.clone(),
            *activation,
            permission,
            *prepared,
            Instant::now() + Duration::from_secs(30),
        )
        .await
        .expect("actual admitted direct factory");
    // NO await between the factory return and this real filesystem failure.
    std::fs::rename(&original_path, &missing_path).expect("remove original path before owner poll");
    eprintln!("Direct unpublished fixture: original factory returned and source renamed before first poll");
    let charged = runtime.accounting().expect("original pre-open R").used;
    assert!(charged.handles > 0 && charged.peak_memory_bytes > 0);
    assert_eq!(manager.fixture_source_direct_restart_custody(), (1, 0, 0));
    let started = tokio::time::timeout(
        Duration::from_secs(30),
        actor.open_direct_start(Instant::now() + Duration::from_secs(30)),
    )
    .await
    .expect("FAILURE watchdog: actual missing-file open did not return");
    assert!(matches!(
        started,
        Err(crate::transcode::source_actor::LiveRefusal {
            error: crate::transcode::source_actor::SourceWorkerError::Unresolved
                | crate::transcode::source_actor::SourceWorkerError::Unavailable,
            ..
        })
    ));
    let retired = tokio::time::timeout(Duration::from_secs(30), actor.retire_for_test())
        .await
        .expect("FAILURE watchdog: actual unpublished owner failed to retire");
    assert_eq!(
        retired,
        Err(crate::transcode::source_actor::SourceWorkerError::Unresolved)
    );
    assert!(state
        .store
        .media_session_route_by_incarnation(&assignment.binding().incarnation_id().to_string(),)
        .await
        .expect("actual unpublished route read")
        .is_none());
    assert_eq!(
        runtime
            .accounting()
            .expect("same R before original worker handoff")
            .used,
        charged
    );
    assert_eq!(
        state
            .cluster
            .operations()
            .drain_status(0)
            .await
            .admissions_in_flight,
        1
    );
    ingress.close().await;

    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            // Only the actual positive original worker join can install its
            // real native-closed ticket. No DTO or finished bit creates it.
            state.reconcile_source_direct_for_test();
            let custody = manager.fixture_source_direct_restart_custody();
            if custody.1 == 1 {
                assert_eq!(custody.0, 0);
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("FAILURE watchdog: original unpublished ticket was stranded");
    assert_eq!(
        state
            .cluster
            .operations()
            .drain_status(0)
            .await
            .admissions_in_flight,
        1,
        "native ticket handoff alone is not the final joined settlement"
    );
    assert_eq!(
        runtime
            .accounting()
            .expect("same original resource accounting")
            .used,
        charged
    );
    assert!(runtime
        .affected_owner_inventory()
        .snapshot()
        .expect("original owner census snapshot")
        .records()
        .any(|row| matches!(
            row.kind,
            plurx_core::adaptive_resources::owner_inventory::OwnerKind::Reference { .. }
        )));
    // A real escaped actor alias is part of the charged application payload.
    // It may not survive a refund merely because its direct-file alias retired.
    drop(actor);
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let custody = manager.fixture_source_direct_restart_custody();
            assert_eq!(custody.0, 0);
            assert_eq!(custody.1, 1);
            if custody.2 == 1 {
                state.reconcile_source_direct_for_test();
                assert_eq!(manager.fixture_source_direct_restart_custody(), (0, 0, 0));
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("FAILURE watchdog: same unpublished ticket did not finish typed retirement");
    assert_eq!(
        runtime.accounting().expect("actual typed R refund").used,
        plurx_core::adaptive_resources::ResourceVector::default()
    );
    let status = state.cluster.operations().drain_status(0).await;
    assert_eq!(status.admissions_in_flight, 0);
    assert!(
        status.drained,
        "known original closure must not poison restart uncertainty"
    );
    assert_eq!(
        state
            .store
            .settle_source_assigned_without_activation(&assignment)
            .await
            .expect("real Source SQL cleanup remains separate from direct R"),
        SourceReleaseOutcome::Released
    );
    std::fs::rename(&missing_path, &original_path).expect("restore source after actual retirement");
    drop(manager);
    drop(state);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_direct_original_worker_and_payload_reference_close_after_response_guard() {
    let fixture =
        super::super::real_source_start_fixture_with(super::super::SourceFixtureMode::Direct, None)
            .await;
    let state = &fixture.state;
    let manager = &state.transcode;
    let runtime = state
        .resource_runtime
        .as_ref()
        .expect("actual selected local direct runtime");
    let snapshot = state
        .store
        .playback_planning_snapshot(1, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .expect("original planning snapshot read")
        .expect("original fixture file");
    let opened = manager
        .open_local_direct(
            Some(runtime),
            plurx_core::adaptive_resources::runtime::direct_source::DirectSourceBinding::Local {
                authenticated_user_id: 1,
                file_id: snapshot.file.id,
            },
            &snapshot.file,
            Instant::now() + Duration::from_secs(30),
        )
        .await
        .expect("actual admitted local direct open");
    assert_eq!(opened.length, snapshot.file.size as u64);
    let charged = runtime
        .accounting()
        .expect("same original resource accounting")
        .used;
    assert!(charged.handles > 0);
    assert_eq!(manager.fixture_local_direct_custody(), (1, 0));
    assert!(runtime
        .affected_owner_inventory()
        .snapshot()
        .expect("original owner census snapshot")
        .records()
        .any(|row| matches!(
            row.kind,
            plurx_core::adaptive_resources::owner_inventory::OwnerKind::Reference { .. }
        )));
    manager.fixture_drive_local_direct();
    assert_eq!(
        runtime
            .accounting()
            .expect("same original resource accounting")
            .used,
        charged
    );
    drop(opened);
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            manager.fixture_drive_local_direct();
            if manager.fixture_local_direct_custody() == (0, 0) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("actual original local worker and same ticket close");
    assert_eq!(
        runtime
            .accounting()
            .expect("same original resource accounting")
            .used,
        plurx_core::adaptive_resources::ResourceVector::default()
    );
    assert_eq!(
        runtime
            .affected_owner_inventory()
            .snapshot()
            .expect("original owner census snapshot")
            .records()
            .count(),
        0
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_direct_service_counts_emitted_verified_ranges_and_skips_head_and_stale_reads() {
    use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
    use futures_util::StreamExt;
    use plurx_core::process::observation::{Metric, UnknownReason};
    use plurx_core::resource_observation::ServiceUnit;

    let fixture =
        super::super::real_source_start_fixture_with(super::super::SourceFixtureMode::Direct, None)
            .await;
    let state = &fixture.state;
    let file = state
        .store
        .playback_planning_snapshot(1, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .expect("assigned source snapshot")
        .expect("real fixture file")
        .file;
    let mut headers = HeaderMap::new();
    headers.insert(header::RANGE, HeaderValue::from_static("bytes=0-15"));

    let request = |method: &'static Method| {
        crate::http::stream::serve_authorized_file_range(state, 1, &file, &headers, method)
    };
    let observe = || {
        state
            .transcode
            .local_direct_service(Instant::now())
            .expect("direct service inventory available")
    };

    let head = request(&Method::HEAD).await.expect("actual direct HEAD");
    assert!(head.status().is_success());
    assert!(observe().is_empty());
    drop(head);

    let response = request(&Method::GET).await.expect("actual direct range");
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert!(observe().is_empty(), "headers emit no bytes");
    let mut body = response.into_body().into_data_stream();
    let bytes = body
        .next()
        .await
        .expect("first emitted range")
        .expect("verified bytes");
    assert_eq!(bytes.len(), 16);
    let rows = observe();
    let [sample] = rows.as_slice() else {
        panic!("one original active range observation");
    };
    assert_ne!(sample.generation, 0);
    assert_eq!(sample.unit, ServiceUnit::Bytes);
    assert_eq!(sample.completed, 16);
    assert!(matches!(sample.deadline_slack_ms, Metric::Known(_)));
    assert_eq!(
        sample.queued_bytes,
        Metric::Unknown(UnknownReason::InsufficientEvidence)
    );
    drop(body);
    assert!(
        observe().is_empty(),
        "the last frame can outlive the observed body"
    );
    drop(bytes);

    let stale = request(&Method::GET)
        .await
        .expect("open the original range before drift");
    let changed = std::fs::OpenOptions::new()
        .write(true)
        .open(&file.path)
        .expect("change the exact opened fixture source");
    changed
        .set_len(file.size as u64 + 1)
        .expect("change original inode inventory");
    drop(changed);
    let mut body = stale.into_body().into_data_stream();
    assert!(body
        .next()
        .await
        .expect("source drift is a body failure")
        .is_err());
    assert!(
        observe().is_empty(),
        "a failed original read emits no service"
    );
    drop(body);

    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            state.transcode.fixture_drive_local_direct();
            if state.transcode.fixture_local_direct_custody() == (0, 0) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("same original direct owners settle through their existing workers");
    fixture.shutdown().await;
}

/// A local direct play on a node opened the way the daemon opens it: the
/// real selected Store, its startup custody, and a fresh capacity refresh.
/// The request is the one `open_local_direct` makes. A refusal names every
/// precondition the direct source checks before reservation that this node
/// does not meet, beside the accounting snapshot it was decided against.
#[tokio::test]
async fn local_direct_play_prepares_on_the_real_node_runtime() {
    use crate::transcode::TranscodeManager;
    use plurx_core::adaptive_resources::runtime::direct_source::DirectSourceBinding;
    use plurx_core::adaptive_resources::ResourceVector;
    use plurx_core::domain::MediaFile;
    use plurx_core::process::observation::Metric;

    fn known(metric: &Metric<u64>) -> String {
        match metric {
            Metric::Known(value) => format!("known {value}"),
            Metric::Unknown(reason) => format!("unknown ({reason:?})"),
        }
    }

    let node = crate::test_runtime::RealRuntime::open().await;
    let runtime = node.handle();
    let root = crate::test_tempdir().expect("direct play root");
    let path = root.path().join("direct-play.bin");
    std::fs::write(&path, vec![0x5a_u8; 256 * 1024]).expect("direct play source");
    let metadata = std::fs::metadata(&path).expect("direct play metadata");
    let file = MediaFile {
        audio_equivalence: Vec::new(),
        downloaded_subtitles: Vec::new(),
        id: 1,
        item_id: 1,
        path,
        size: metadata.len() as i64,
        mtime: metadata
            .modified()
            .expect("mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("unix mtime")
            .as_secs() as i64,
        duration_ms: None,
        container: None,
        video_codec: None,
        video_codec_tag: None,
        field_order: None,
        video_profile: None,
        width: None,
        height: None,
        bit_depth: None,
        hdr: None,
        hdr_format: None,
        max_cll: None,
        max_fall: None,
        mastering_max_luminance: None,
        luminance_source: None,
        hdr10plus_authored: None,
        bitrate: None,
        audio_streams: vec![],
        subtitle_streams: vec![],
        scanned_at: 1,
        audio_offset_ms: 0,
        probed: true,
        dolby_vision: Default::default(),
    };
    let deadline = Instant::now() + Duration::from_secs(25);
    let epoch = runtime
        .refresh_admission_capacity(deadline)
        .await
        .expect("this node observes its admission capacity");
    // The request `open_local_direct` makes; it must fit its bounds here.
    assert!(
        TranscodeManager::local_direct_request_fits_for_test(
            DirectSourceBinding::Local {
                authenticated_user_id: 7,
                file_id: file.id,
            },
            &file,
            epoch,
        ),
        "the local direct request fits its bounds"
    );

    let snapshot = runtime.accounting().expect("ledger accounting");
    let os_boot = &runtime.owner().os_boot;
    let mut unmet = Vec::new();
    if snapshot.limit_epoch != epoch {
        unmet.push(format!(
            "request epoch {epoch} is not the ledger epoch {}",
            snapshot.limit_epoch
        ));
    }
    if !matches!(snapshot.capacity.cpu_ns_per_second, Metric::Known(value) if value > 0) {
        unmet.push("the read domain needs known, positive node CPU capacity".to_owned());
    }
    if !matches!(
        os_boot,
        plurx_core::resource_custody::BootIdentity::Known { provider, .. } if provider.len() <= 128
    ) {
        unmet.push("the filesystem domain needs a known boot identity".to_owned());
    }
    if let Err(error) = std::fs::metadata("/proc/self/ns/mnt") {
        unmet.push(format!("the mount namespace is unreadable: {error}"));
    }
    let context = format!(
        "unmet preconditions: {unmet:?}; ledger epoch {}, cpu {}, memory {}, kernel tasks {}, \
         handles {}, observation age {} ms, os_boot {os_boot:?}",
        snapshot.limit_epoch,
        known(&snapshot.capacity.cpu_ns_per_second),
        known(&snapshot.capacity.memory_bytes),
        known(&snapshot.capacity.kernel_tasks),
        known(&snapshot.capacity.handles),
        known(&snapshot.capacity_observation_age_ms),
    );

    // Open it the way a direct-play route does: the daemon's state holds this
    // node's runtime, and `open_local_direct` wraps the lease, starts its
    // original worker and only then opens the source.
    let store: Arc<dyn plurx_core::store::Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("direct play store"));
    let state = crate::test_state::new_with_runtime(
        "test".into(),
        store,
        crate::dirs::Dirs {
            artwork: root.path().join("artwork"),
            transcode: root.path().join("transcode"),
            cache: root.path().join("cache"),
            subs: root.path().join("subs"),
            runtime_cache: root.path().join("runtime"),
            renditions: root.path().join("renditions"),
        },
        "test-node".into(),
        Default::default(),
        Default::default(),
        Arc::new(crate::logbuf::LogBuffer::new(64)),
        Some(Arc::clone(&runtime)),
    );
    let manager = &state.transcode;
    let opened = match manager
        .open_local_direct(
            state.resource_runtime.as_ref(),
            DirectSourceBinding::Local {
                authenticated_user_id: 7,
                file_id: file.id,
            },
            &file,
            deadline,
        )
        .await
    {
        Ok(opened) => opened,
        Err(error) => panic!("local direct open refused: {error:?}; {context}"),
    };
    assert_eq!(
        opened.length, file.size as u64,
        "the opened source is the scanned file"
    );
    assert_eq!(manager.fixture_local_direct_custody(), (1, 0));

    drop(opened);
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            manager.fixture_drive_local_direct();
            if manager.fixture_local_direct_custody() == (0, 0) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the direct play settles on the node it was charged to");
    assert_eq!(
        runtime.accounting().expect("ledger accounting").used,
        ResourceVector::default(),
        "the settled play leaves no charge behind"
    );
}

/// One direct-play file, and a daemon state on this node's real runtime.
struct LocalDirectNode {
    state: crate::state::AppState,
    runtime: Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>,
    file: plurx_core::domain::MediaFile,
    // Drop order: the state goes before the custody and files it uses.
    _node: crate::test_runtime::RealRuntime,
    _root: tempfile::TempDir,
}

impl LocalDirectNode {
    async fn open() -> Self {
        // A failed first range never reaches the slot-release assertion.
        // Keep the refusal stage and capacity evidence in the test output.
        let _ = tracing_subscriber::fmt()
            .with_test_writer()
            .with_env_filter("plurxd::transcode=warn")
            .try_init();
        let node = crate::test_runtime::RealRuntime::open().await;
        let runtime = node.handle();
        let root = crate::test_tempdir().expect("direct play root");
        let path = root.path().join("direct-play.bin");
        std::fs::write(&path, vec![0x5a_u8; 256 * 1024]).expect("direct play source");
        let metadata = std::fs::metadata(&path).expect("direct play metadata");
        let file = plurx_core::domain::MediaFile {
            audio_equivalence: Vec::new(),
            downloaded_subtitles: Vec::new(),
            id: 1,
            item_id: 1,
            path,
            size: metadata.len() as i64,
            mtime: metadata
                .modified()
                .expect("mtime")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("unix mtime")
                .as_secs() as i64,
            duration_ms: None,
            container: None,
            video_codec: None,
            video_codec_tag: None,
            field_order: None,
            video_profile: None,
            width: None,
            height: None,
            bit_depth: None,
            hdr: None,
            hdr_format: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            hdr10plus_authored: None,
            bitrate: None,
            audio_streams: vec![],
            subtitle_streams: vec![],
            scanned_at: 1,
            audio_offset_ms: 0,
            probed: true,
            dolby_vision: Default::default(),
        };
        let store: Arc<dyn plurx_core::store::Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("direct play store"));
        let state = crate::test_state::new_with_runtime(
            "test".into(),
            store,
            crate::dirs::Dirs {
                artwork: root.path().join("artwork"),
                transcode: root.path().join("transcode"),
                cache: root.path().join("cache"),
                subs: root.path().join("subs"),
                runtime_cache: root.path().join("runtime"),
                renditions: root.path().join("renditions"),
            },
            "test-node".into(),
            Default::default(),
            Default::default(),
            Arc::new(crate::logbuf::LogBuffer::new(64)),
            Some(Arc::clone(&runtime)),
        );
        Self {
            state,
            runtime,
            file,
            _node: node,
            _root: root,
        }
    }

    /// Open the file as a direct-play route does.
    async fn try_open(
        &self,
    ) -> Result<
        crate::transcode::local_direct::LocalDirectOpen,
        crate::transcode::local_direct::LocalDirectFailure,
    > {
        self.state
            .transcode
            .open_local_direct(
                self.state.resource_runtime.as_ref(),
                plurx_core::adaptive_resources::runtime::direct_source::DirectSourceBinding::Local {
                    authenticated_user_id: 7,
                    file_id: self.file.id,
                },
                &self.file,
                Instant::now() + Duration::from_secs(25),
            )
            .await
    }

    /// Open the file, then let it settle.
    async fn play(&self) {
        let opened = self
            .try_open()
            .await
            .unwrap_or_else(|error| panic!("local direct open refused: {error:?}"));
        assert_eq!(opened.length, self.file.size as u64);
        drop(opened);
        self.settled().await;
    }

    /// Drive the manager's maintenance until every owner slot is back.
    async fn settled(&self) {
        let manager = &self.state.transcode;
        tokio::time::timeout(Duration::from_secs(60), async {
            while manager.fixture_local_direct_custody() != (0, 0) {
                manager.fixture_drive_local_direct();
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the direct play settles");
        self.assert_no_charge();
    }

    fn assert_no_charge(&self) {
        assert_eq!(
            self.runtime.accounting().expect("ledger accounting").used,
            plurx_core::adaptive_resources::ResourceVector::default(),
            "a settled play leaves no charge behind"
        );
    }
}

/// The disk refuses to store the charge of a direct play, so the play gets a
/// 503. Its owner slot used to stay taken until the process ended, and 64 such
/// failures refused every later direct play.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_play_the_journal_refused_gives_its_owner_slot_back() {
    let node = LocalDirectNode::open().await;
    for _ in 0..3 {
        let journal = rusqlite::Connection::open(node._node.custody_journal())
            .expect("second journal connection");
        journal
            .execute_batch("BEGIN IMMEDIATE")
            .expect("journal write lock");
        let refused = node
            .state
            .transcode
            .open_local_direct(
                node.state.resource_runtime.as_ref(),
                plurx_core::adaptive_resources::runtime::direct_source::DirectSourceBinding::Local {
                    authenticated_user_id: 7,
                    file_id: node.file.id,
                },
                &node.file,
                Instant::now() + Duration::from_secs(25),
            )
            .await;
        assert!(refused.is_err(), "the charge cannot be stored");
        assert_eq!(
            node.state.transcode.fixture_local_direct_custody(),
            (1, 0),
            "the play was refused after it took its owner slot"
        );
        journal
            .execute_batch("ROLLBACK")
            .expect("the disk recovers");
        drop(journal);
        node.settled().await;
    }
    node.play().await;
}

/// A viewer's direct play stops a background playback trial and waits for it
/// to clean up. That can take longer than the second a capacity sample is
/// good for, so a sample taken before the wait refused the play with a 503.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_play_opens_after_a_playback_trial_is_slow_to_clean_up() {
    let node = LocalDirectNode::open().await;
    let admissions = node.state.transcode.admissions();
    let hold = admissions
        .try_admit_software(2, 1, plurxd_admission::admission::Priority::Live)
        .expect("the trial's producer");
    let epoch = admissions.capture_trial_epoch().expect("an idle lane");
    let exclusion = node
        .state
        .store
        .local_dvr_trial_exclusion(tokio::time::Instant::now() + Duration::from_secs(20))
        .await
        .expect("durable capture snapshot")
        .expect("no capture is due");
    let mut trial = hold
        .try_acquire_playback_trial_lane(epoch.with_exclusion(exclusion, None))
        .expect("the trial lane");
    trial.arm_native();
    let cleanup = tokio::spawn(async move {
        trial.stop_token().cancelled().await;
        // Longer than a capacity sample is good for.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        trial.known_finished();
    });
    node.play().await;
    cleanup.await.expect("the trial cleaned up");
}

/// A host that stalls between the capacity sample and the reservation leaves
/// the sample too old to reserve on. The node may have plenty of room, so the
/// open takes another sample instead of refusing the play. The clock samples
/// are judged by starts far enough ahead that the first one is expired.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_play_samples_capacity_again_when_the_first_sample_expires() {
    let node = LocalDirectNode::open().await;
    node.runtime
        .fixture_hold_evidence_clock_ahead(Duration::from_millis(2500));
    node.play().await;
}

/// A direct play with the daemon's maintenance loop running but never ticking
/// after its first tick, so whatever frees an owner slot is a wakeup.
struct TicklessDirectPlay {
    node: LocalDirectNode,
    reaper: tokio::task::JoinHandle<()>,
}

impl TicklessDirectPlay {
    async fn start() -> Self {
        let node = LocalDirectNode::open().await;
        // The loop's immediate first tick calls back after it has reconciled
        // the slots, so every slot freed later is freed by a wakeup.
        let ticked = Arc::new(tokio::sync::Notify::new());
        let reaper = tokio::spawn(
            Arc::clone(&node.state.transcode).fixture_reap_loop_without_ticks({
                let ticked = Arc::clone(&ticked);
                Box::new(move || ticked.notify_one())
            }),
        );
        tokio::time::timeout(Duration::from_secs(60), ticked.notified())
            .await
            .expect("the reap loop finishes its first pass");
        Self { node, reaper }
    }

    fn custody(&self) -> (usize, usize) {
        self.node.state.transcode.fixture_local_direct_custody()
    }

    async fn released(&self, what: String) {
        // No tick can free a slot here, so this bound is only a hang guard: a
        // settle writes the durable ledger, and a stalled host can hold one
        // write for many seconds.
        tokio::time::timeout(Duration::from_secs(60), async {
            while self.custody() != (0, 0) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "{what} still held 60 s after finishing: (active, settling) = {:?}; \
                 no wakeup freed it",
                self.custody()
            )
        });
    }

    async fn finish(self) {
        self.reaper.abort();
        let _ = self.reaper.await;
        self.node.assert_no_charge();
    }
}

/// A direct play is a run of range requests, each holding one of 64 owner
/// slots until the manager reconciles it. Slots were reconciled only on the
/// 15-second maintenance tick (two ticks to free one), so a player asking
/// for ranges faster than about two a second held them all and the next
/// range got 503 "every owner slot is held" (seen live in production). With the
/// daemon's maintenance loop running but never ticking, finished ranges must
/// still give their slots back, and more ranges than there are slots must open
/// one after another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn finished_direct_ranges_free_their_owner_slots_without_waiting_for_the_tick() {
    const SLOTS: usize = 64;
    let play = TicklessDirectPlay::start().await;

    // Every slot held at once: the next range is refused, as seen live.
    let mut held = Vec::with_capacity(SLOTS);
    for range in 0..SLOTS {
        match play.node.try_open().await {
            Ok(opened) => held.push(opened),
            Err(error) => panic!("held range {range} refused: {error:?}"),
        }
    }
    assert_eq!(play.custody(), (SLOTS, 0));
    assert!(
        play.node.try_open().await.is_err(),
        "a 65th concurrent range has no slot"
    );

    // They finish, and every slot comes back without a tick.
    drop(held);
    play.released(format!("one of {SLOTS} finished ranges"))
        .await;

    // A player's run of back-to-back ranges, more than there are slots.
    for range in 0..SLOTS + 8 {
        match play.node.try_open().await {
            Ok(opened) => drop(opened),
            Err(error) => panic!("range {range} refused: {error:?}"),
        }
        play.released(format!("range {range}")).await;
    }

    // A real player does not wait for that. Its next range lands a few
    // milliseconds after the last one ended, while the shared read domain is
    // still settling, and has to open all the same.
    for range in 0..200_u64 {
        match play.node.try_open().await {
            Ok(opened) => drop(opened),
            Err(error) => panic!("range {range}, soon after the last, refused: {error:?}"),
        }
        tokio::time::sleep(Duration::from_millis(range % 20)).await;
    }
    play.released("the last of the player's ranges".into())
        .await;
    play.finish().await;
}

/// The wakeup that frees a slot must come after Tokio has marked the slot's
/// task finished. Sent by the task itself it came before, and a host that
/// took the task's thread away in between let the reap loop, awake on another
/// worker, spend the wakeup on a task it could not join yet: the slot stayed
/// held until the 15-second tick. Each task here is held at that point, with
/// its worker's queue handed to another thread, for several times as long as
/// the loop used to keep looking.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_range_task_that_returns_slowly_still_frees_its_owner_slot() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let play = TicklessDirectPlay::start().await;
    let returns = Arc::new(AtomicUsize::new(0));
    let returning = {
        let returns = Arc::clone(&returns);
        move || {
            returns.fetch_add(1, Ordering::SeqCst);
            tokio::task::block_in_place(|| std::thread::sleep(Duration::from_millis(500)));
        }
    };
    *play
        .node
        .state
        .transcode
        .test_hooks()
        .local_direct_task_returning
        .lock()
        .expect("returning hook") = Some(Arc::new(returning));
    match play.node.try_open().await {
        Ok(opened) => drop(opened),
        Err(error) => panic!("range refused: {error:?}"),
    }
    play.released("a range whose tasks return slowly".into())
        .await;
    assert_eq!(
        returns.load(Ordering::SeqCst),
        2,
        "the original worker and its settle were each held once"
    );
    play.finish().await;
}
