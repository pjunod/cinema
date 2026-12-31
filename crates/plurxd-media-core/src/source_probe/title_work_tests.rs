use super::*;

#[cfg(feature = "test-support")]
use plurx_core::store::background_jobs_probe::ProbeCoordinator;

/// Tools whose renderer key is synthetic; nothing here launches them.
fn synthetic_tools() -> Arc<ToolSet> {
    use plurx_core::transcode::dv_processing::{DvBackendIdentity, DvDigest};
    let digest = |n: u8| DvDigest::new(format!("{n:064x}")).expect("digest");
    Arc::new(ToolSet::lifecycle_fixture(
        DvBackendIdentity::new(digest(1), digest(2), digest(3), digest(4), 1, digest(5))
            .expect("backend"),
    ))
}
#[cfg(any(test, feature = "test-support"))]
use plurx_core::{
    domain::{DolbyVisionFacts, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult},
    store::{background_jobs::ClaimOutcome, SqliteStore, Store},
};

#[cfg(feature = "test-support")]
pub async fn title_priority_walk_reaches_runnable_probe_beyond_unreadable_first_page(
    fixture: impl FnOnce(
        &std::path::Path,
        Arc<dyn Store>,
        plurx_core::transcode::EncoderCaps,
    ) -> ProbeDeps,
) {
    let dir = crate::test_tempdir().expect("scratch");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let mut state = fixture(dir.path(), Arc::clone(&store), Default::default());
    let library = store
        .create_library(&NewLibrary {
            name: "title-priority".into(),
            kind: LibraryKind::Movies,
            paths: vec![dir.path().into()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "title".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let path = dir.path().join("readable.mkv");
    tokio::fs::write(&path, b"fixture")
        .await
        .expect("readable source");
    let (size, mtime) = snapshot(&path).await.expect("snapshot");
    let file = store
        .upsert_file(
            item,
            path.to_str().expect("path"),
            size,
            mtime,
            &ProbeResult {
                video_codec: Some("hevc".into()),
                dolby_vision: DolbyVisionFacts {
                    profile: Some(7),
                    el_present: Some(true),
                    rpu_present: Some(true),
                    ..Default::default()
                },
                raw_json: Some("{}".into()),
                ..Default::default()
            },
        )
        .await
        .expect("DV file");
    // One demand per physical source: repeated requests for one offline file
    // correctly join its existing job instead of filling a candidate page.
    let mut unreadable = Vec::new();
    for index in 0..128 {
        unreadable.push(
            store
                .upsert_file(
                    item,
                    dir.path()
                        .join(format!("offline-{index}.mkv"))
                        .to_str()
                        .expect("path"),
                    size,
                    mtime,
                    &Default::default(),
                )
                .await
                .expect("distinct offline file"),
        );
    }
    let scanner = "a".repeat(64);
    let revision = store
        .dv_title_demands(&scanner, 0, now_ms())
        .await
        .expect("demand")[0]
        .probe_revision;
    let revision = store
        .bind_dv_title_demand(revision, &scanner, 1, 1_000)
        .await
        .expect("bind")
        .expect("current");
    let now = now_ms();
    let title_id = uuid::Uuid::new_v4().to_string();
    let request = |id: &str| JobRequest {
        scope: "title-priority".into(),
        request_id: id.into(),
        request_digest: "b".repeat(64),
        consumer_kind: "probe".into(),
        consumer_ref: id.into(),
        target_node_id: None,
        deadline_ms: None,
        retain_identity: false,
    };
    assert!(matches!(
        store
            .enqueue_job(EnqueueJob {
                id: title_id.clone(),
                payload: JobPayload::DvTitleScan {
                    file_id: file,
                    source_size: size,
                    source_mtime: mtime,
                    probe_revision: revision,
                    scanner_digest: scanner.clone()
                },
                dedupe_key: "title-priority".into(),
                priority: 0,
                not_before_ms: now,
                now_ms: now,
                request: request(&title_id),
            })
            .await
            .expect("enqueue title"),
        EnqueueOutcome::Accepted { .. }
    ));
    // These fixture coordinators must cover population and both page reads.
    // The assertions below explicitly retire their actual authority.
    let coordinator_expires = now + 300_000;
    let plurx_core::cluster::coordination::LeaseClaim::Acquired(lease) = store
        .acquire_lease("repair:probe", "coordinator", now, coordinator_expires)
        .await
        .expect("coordinator")
    else {
        panic!("lease");
    };
    let coordinator = ProbeCoordinator::from_lease(&lease);
    // A coordinator may own at most 128 active probes. A separate, valid
    // library scan can supply the next page while the repair page is full.
    let plurx_core::cluster::coordination::LeaseClaim::Acquired(scan_lease) = store
        .acquire_lease(
            &format!("scan:library:{}", library.id),
            "scan-coordinator",
            now,
            coordinator_expires,
        )
        .await
        .expect("library scan coordinator")
    else {
        panic!("scan lease");
    };
    let scan_coordinator = ProbeCoordinator::from_lease(&scan_lease);
    for (index, file_id) in unreadable
        .iter()
        .copied()
        .chain(std::iter::once(file))
        .enumerate()
    {
        let id = uuid::Uuid::new_v4().to_string();
        let pipeline = "a".repeat(64);
        let coordinator = if index < 128 {
            &coordinator
        } else {
            &scan_coordinator
        };
        assert!(matches!(
            store
                .enqueue_job(EnqueueJob {
                    id: id.clone(),
                    payload: JobPayload::MediaProbe {
                        file_id,
                        source_generation: plurx_core::store::background_jobs_probe::generation(
                            file_id,
                            size,
                            mtime,
                            coordinator,
                            &pipeline
                        ),
                        source_size: size,
                        source_mtime: mtime,
                        probe_digest: pipeline,
                        coordinator: coordinator.clone(),
                    },
                    dedupe_key: format!("priority-probe:{index}"),
                    priority: if index < 128 { 3 } else { 1 },
                    not_before_ms: now,
                    now_ms: now,
                    request: request(&id),
                })
                .await
                .expect("enqueue probe"),
            EnqueueOutcome::Accepted { .. }
        ));
    }
    // Start the real 30-second title lease after the deliberately large
    // candidate population has been committed.
    let claim_time = now_ms();
    assert!(matches!(
        store
            .claim_job(ClaimJob {
                job_id: title_id.clone(),
                expected_revision: 0,
                node_id: state.node_id.clone(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::DvTitleScan,
                payload_version: 1,
                now_ms: claim_time,
                dispatched_at_ms: claim_time,
            })
            .await
            .expect("claim title"),
        ClaimOutcome::Claimed { .. }
    ));
    let mut task = TitleTask {
        work: Box::pin(std::future::pending()),
        cancel: CancellationToken::new(),
        yield_reason: Default::default(),
        job_id: title_id.clone(),
        probe_pipeline: "a".repeat(64),
        probe_after: None,
        scanner: "a".repeat(64),
        tools: synthetic_tools(),
        file_id: file,
        probe_revision: revision,
        playback_requested: false,
        playback_recipe: None,
        live_after: 0,
        requalify: false,
    };
    assert!(!task
        .should_yield(&state)
        .await
        .expect("unreadable first page cannot preempt"));
    assert!(
        task.probe_after.is_some(),
        "nonfinal priority page must retain cursor"
    );
    assert!(task
        .should_yield(&state)
        .await
        .expect("runnable next page preempts"));
    assert_eq!(
        interruption_code(&task.yield_reason),
        "title_yielded_to_probe",
        "the yielded attempt records which work it gave way to"
    );
    // Offline/expired coordinators are not runnable, even with readable media.
    store
        .release_lease(&lease, now_ms())
        .await
        .expect("coordinator offline");
    store
        .release_lease(&scan_lease, now_ms())
        .await
        .expect("scan coordinator offline");
    task.probe_after = None;
    assert!(!task.should_yield(&state).await.expect("offline first page"));
    assert!(!task.should_yield(&state).await.expect("offline next page"));
    let viewer_id = uuid::Uuid::new_v4().to_string();
    let mut viewer_request = request(&viewer_id);
    viewer_request.consumer_kind = "playback_qualification".into();
    viewer_request.deadline_ms = Some(now_ms().saturating_add(60_000));
    assert!(matches!(
        store
            .enqueue_job(EnqueueJob {
                id: uuid::Uuid::new_v4().to_string(),
                payload: JobPayload::DvTitleScan {
                    file_id: file,
                    source_size: size,
                    source_mtime: mtime,
                    probe_revision: revision,
                    scanner_digest: scanner,
                },
                dedupe_key: "title-priority".into(),
                priority: 3,
                not_before_ms: now_ms(),
                now_ms: now_ms(),
                request: viewer_request,
            })
            .await
            .expect("join exact running title"),
        EnqueueOutcome::Accepted { job_id, .. } if job_id == title_id
    ));
    assert!(!task
        .should_yield(&state)
        .await
        .expect("interest without an exact pending recipe cannot preempt"));
    // A waiter alone cannot hold live admission once its exact recipe work
    // is absent. Cancellation likewise returns the lane to maintenance.
    task.playback_requested = true;
    assert!(task
        .should_yield(&state)
        .await
        .expect("no exact pending recipe retains no live lane"));
    let caps = plurx_core::transcode::EncoderCaps {
        vaapi: true,
        vaapi_hdr_policy: Some(plurx_core::transcode::VaapiHdrPolicy::MesaRadeonsiVbaq),
        vaapi_driver: Some("Mesa Gallium driver for AMD fixture (radeonsi)".into()),
        ..Default::default()
    };
    state.transcode = Arc::new(
        crate::transcode::TranscodeManager::new(
            Arc::clone(&store),
            dir.path().join("live-runtime"),
            caps,
            plurx_core::transcode::Pipeline::Cpu,
        )
        .with_hdr10_passthrough_vaapi(true),
    );
    let envelope = plurx_core::transcode::EnhancementRateEnvelope::resolve(
        90_000,
        plurx_core::transcode::EnhancementRateProvenance::ContainerAverageVideoUpperBound,
        3840,
        2160,
        (24, 1),
        true,
        Default::default(),
    )
    .expect("exact recipe envelope");
    let recipe = plurx_core::transcode::dv_fel_qualification::FelRecipeRequest::new(
        super::fel_backend(&state, &task.tools)
            .await
            .expect("synthetic backend identity"),
        size,
        mtime,
        envelope,
        plurx_core::transcode::dv_fel_qualification::FelRecipeOutput::new(0, (3840, 2160), (24, 1)),
    );
    assert!(store
        .request_dv_fel_variant(file, &recipe)
        .await
        .expect("pending exact recipe"));
    store
        .put_setting(plurx_core::store::keys::DV_FEL_REENCODE, "1")
        .await
        .expect("FEL re-encoding on");
    task.playback_recipe = Some(recipe.identity.clone());
    assert!(store
        .attach_dv_title_viewer(plurx_core::store::dv_title_jobs::TitleViewerRequest {
            file_id: file,
            viewer: viewer_id.clone(),
            request: recipe.clone(),
            scanner_digest: task.scanner.clone(),
            scanner_generation: 1,
            deadline_ms: now_ms().saturating_add(60_000),
            now_ms: now_ms(),
        })
        .await
        .expect("renew exact interest on the already-owned title"));
    assert!(!task
        .should_yield(&state)
        .await
        .expect("own renewed exact interest retains live lane"));
    // With FEL re-encoding off the measurement would decline at once and
    // leave the request pending: the viewer's interest holds no live lane.
    store
        .put_setting(plurx_core::store::keys::DV_FEL_REENCODE, "0")
        .await
        .expect("FEL re-encoding off");
    assert!(task
        .should_yield(&state)
        .await
        .expect("a request this node will not measure retains no live lane"));
    store
        .put_setting(plurx_core::store::keys::DV_FEL_REENCODE, "1")
        .await
        .expect("FEL re-encoding on again");
    assert!(!task
        .should_yield(&state)
        .await
        .expect("the measurable request retains its live lane again"));
    task.playback_requested = false;
    assert!(task
        .should_yield(&state)
        .await
        .expect("same-file live upgrade preempts maintenance"));
    task.playback_requested = true;
    let peer_envelope = plurx_core::transcode::EnhancementRateEnvelope::resolve(
        90_000,
        plurx_core::transcode::EnhancementRateProvenance::ContainerAverageVideoUpperBound,
        3840,
        2160,
        (24, 1),
        true,
        plurx_core::transcode::EnhancementRateLimits {
            video_peak_bps: Some(130_000_000),
            ..Default::default()
        },
    )
    .expect("peer envelope");
    let peer_recipe = plurx_core::transcode::dv_fel_qualification::FelRecipeRequest::new(
        recipe.backend_identity.clone(),
        size,
        mtime,
        peer_envelope,
        recipe.output,
    );
    assert_ne!(peer_recipe.identity, recipe.identity);
    assert!(store
        .request_dv_fel_variant(file, &peer_recipe)
        .await
        .expect("peer recipe"));
    assert!(store
        .attach_dv_title_viewer(plurx_core::store::dv_title_jobs::TitleViewerRequest {
            file_id: file,
            viewer: "peer-viewer".into(),
            request: peer_recipe,
            scanner_digest: task.scanner.clone(),
            scanner_generation: 1,
            deadline_ms: now_ms().saturating_add(60_000),
            now_ms: now_ms(),
        })
        .await
        .expect("peer retains a different recipe on the same file"));
    assert!(!task
        .should_yield(&state)
        .await
        .expect("peer live demand does not preempt this live recipe"));
    store
        .cancel_waiter(plurx_core::store::background_jobs::CancelWaiter {
            scope: "playback-qualification".into(),
            request_id: viewer_id,
            now_ms: now_ms(),
        })
        .await
        .expect("viewer leaves");
    assert!(task
        .should_yield(&state)
        .await
        .expect("another recipe cannot retain the cancelled measurement"));
}

#[tokio::test]
async fn title_stop_awaits_owned_work_instead_of_dropping_it() {
    let cancel = CancellationToken::new();
    let child_cancel = cancel.clone();
    let reaped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done = Arc::clone(&reaped);
    let task = TitleTask {
        work: Box::pin(async move {
            child_cancel.cancelled().await;
            tokio::task::yield_now().await;
            done.store(true, std::sync::atomic::Ordering::Release);
            false
        }),
        cancel,
        yield_reason: Default::default(),
        job_id: uuid::Uuid::new_v4().to_string(),
        probe_pipeline: "a".repeat(64),
        probe_after: None,
        scanner: "a".repeat(64),
        tools: synthetic_tools(),
        file_id: 0,
        probe_revision: 0,
        playback_requested: false,
        playback_recipe: None,
        live_after: 0,
        requalify: false,
    };
    assert!(!task.stop().await);
    assert!(reaped.load(std::sync::atomic::Ordering::Acquire));
}

#[tokio::test]
async fn title_admission_accounts_one_thread_and_reaps_before_ordinary_admission() {
    use plurx_core::transcode::{EncoderCaps, Pipeline};
    use std::time::Duration;
    let dir = crate::test_tempdir().expect("scratch");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "4")
        .await
        .expect("budget");
    let manager = Arc::new(crate::transcode::TranscodeManager::new(
        store,
        dir.path().into(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let admission = Arc::new(
        manager
            .admit_dv_title(false)
            .await
            .expect("title admission"),
    );
    assert_eq!(manager.test_software_threads_in_use(), 1);
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let held = Arc::clone(&manager);
    let marker = dir.path().join("title.pid");
    let child_marker = marker.clone();
    let work = tokio::spawn(async move {
        let result = super::super::run_admitted_probe(
            held.as_ref(),
            &admission,
            &stop,
            &CancellationToken::new(),
            None,
            async {
                plurx_core::process::bounded::output(
                    "/bin/sh",
                    &[
                        "-c".into(),
                        "echo $$ > \"$1\"; exec sleep 60".into(),
                        "title".into(),
                        child_marker.into_os_string(),
                    ],
                    Duration::from_secs(65),
                    1024,
                    plurx_core::process::ChildWork::background("title admission regression"),
                )
                .await
            },
        )
        .await;
        drop(admission);
        result
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("child started");
    assert!(
        manager.admit_fragment(1).await.is_none(),
        "title still owns physical lane"
    );
    cancel.cancel();
    assert!(tokio::time::timeout(Duration::from_secs(5), work)
        .await
        .expect("child reaped")
        .expect("task")
        .is_err());
    assert_eq!(manager.test_software_threads_in_use(), 0);
    let pid = tokio::fs::read_to_string(marker).await.expect("pid");
    #[allow(clippy::disallowed_methods)]
    let status = std::process::Command::new("/bin/kill")
        .args(["-0", pid.trim()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("check reaped child");
    assert!(!status.success());
    assert!(
        manager.admit_fragment(1).await.is_some(),
        "ordinary admission after reap and release"
    );
}

/// The FEL qualification through the real title job: the durable claim, the
/// complete-title scan, the qualification under the job's own admission,
/// publication. `PLURX_FEL_QUALIFY_SOURCE=<P7 FEL title>` (optionally
/// `PLURX_FEL_QUALIFY_SCRATCH`); prints the stored verdict. The scan decodes
/// every picture (hours for a feature on a small worker), so
/// `PLURX_FEL_QUALIFY_WITHOUT_SCAN=1` runs only the job's qualification step
/// (`qualify_if_due` under `run_admitted_probe` with the job's admission)
/// for a whole title.
#[cfg(feature = "test-support")]
pub async fn physical_title_job_qualifies_a_p7_fel_title_and_stores_its_verdict(
    fixture: impl FnOnce(
        &std::path::Path,
        Arc<dyn Store>,
        plurx_core::transcode::EncoderCaps,
        Arc<crate::transcode::TranscodeManager>,
    ) -> ProbeDeps,
) {
    use plurx_core::transcode::dv_fel_qualification as q;
    let source = std::path::PathBuf::from(
        std::env::var("PLURX_FEL_QUALIFY_SOURCE").expect("PLURX_FEL_QUALIFY_SOURCE"),
    );
    let scratch = crate::test_tempdir().expect("scratch");
    let dir = std::env::var("PLURX_FEL_QUALIFY_SCRATCH")
        .map_or_else(|_| scratch.path().to_path_buf(), std::path::PathBuf::from);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let caps = plurx_core::transcode::detect_encoders(&crate::ffmpeg::ffmpeg_bin()).await;
    assert!(
        caps.vaapi_driver.is_some(),
        "the VA driver is identified: {caps:?}"
    );
    let passthrough = crate::ffmpeg::has_hdr10_passthrough_vaapi(caps.vaapi_hdr_policy).await;
    let transcode = Arc::new(
        crate::transcode::TranscodeManager::new(
            Arc::clone(&store),
            dir.join("runtime"),
            caps.clone(),
            plurx_core::transcode::Pipeline::Cpu,
        )
        .with_hdr10_passthrough_vaapi(passthrough),
    );
    let state = fixture(&dir, Arc::clone(&store), caps, transcode);
    std::fs::create_dir_all(dir.join("runtime")).expect("runtime");
    assert!(state.transcode.fel_qualification_capable());
    for key in [
        plurx_core::store::keys::DV_HDR_PROCESSING,
        plurx_core::store::keys::DV_FEL_REENCODE,
    ] {
        store.put_setting(key, "1").await.expect("setting");
    }
    let library = store
        .create_library(&NewLibrary {
            name: "fel".into(),
            kind: LibraryKind::Movies,
            paths: vec![source.parent().expect("parent").into()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "fel".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("probe");
    let (size, mtime) = snapshot(&source).await.expect("snapshot");
    let id = store
        .upsert_file(item, source.to_str().expect("path"), size, mtime, &probe)
        .await
        .expect("file");
    // Each precondition of discovery, named, so a refusal says which.
    assert!(
        state
            .jobs
            .execution_authority()
            .may_execute_job(JobKind::DvTitleScan)
            .await,
        "title jobs may run here"
    );
    let tools = ToolSet::capture().await.expect("helper").expect("helper");
    assert!(
        plurx_core::scan::probe::pipeline_digest().await.is_some(),
        "probe pipeline"
    );
    assert!(
        store
            .dv_title_demands(&tools.title_scanner_digest(), 0, now_ms())
            .await
            .expect("demands")
            .iter()
            .any(|demand| demand.file_id == id),
        "the probed title has a title demand: {:?}",
        store
            .get_file(id)
            .await
            .expect("file")
            .map(|file| file.dolby_vision)
    );
    if std::env::var_os("PLURX_FEL_QUALIFY_WITHOUT_SCAN").is_some() {
        let started = std::time::Instant::now();
        let file = store.get_file(id).await.expect("file").expect("file");
        let document = store
            .get_file_probe_json(id)
            .await
            .expect("probe")
            .expect("probe");
        let admission = Arc::new(
            state
                .transcode
                .admit_dv_title(false)
                .await
                .expect("title admission"),
        );
        let token = CancellationToken::new();
        let outcome = super::super::run_admitted_probe(
            state.transcode.as_ref(),
            &admission,
            &token,
            &CancellationToken::new(),
            None,
            super::super::fel_qualification::qualify_maintenance_if_due(
                super::super::fel_qualification::QualificationDeps {
                    store: state.store.as_ref(),
                    transcode: state.transcode.as_ref(),
                    runtime_cache: &state.runtime_cache_dir,
                },
                &file,
                &document,
                &tools,
                &admission,
                &token,
                super::super::fel_qualification::MaintenanceRecipe::PendingOrNative,
                None,
            ),
        )
        .await
        .expect("qualification");
        let stored = store
            .get_file_probe_json(id)
            .await
            .expect("probe")
            .expect("probe");
        let identity = state
            .transcode
            .fel_identity(&tools.fel_reconstruction_identity())
            .await
            .expect("identity");
        let q::VerdictState::Current(verdict) =
            q::verdict_state(Some(&stored), file.size, file.mtime, &identity)
        else {
            panic!("no FEL verdict stored: {outcome:?}");
        };
        println!(
            "FEL qualification under its job admission: {} seconds={} verdict={}",
            source.display(),
            started.elapsed().as_secs(),
            serde_json::to_string(&verdict).expect("JSON")
        );
        return;
    }
    // The durable job exactly as discovery enqueues and claims it, then the
    // job's own body (`execute`): complete-title scan, the qualification under
    // the job's admission, publication.
    let started = std::time::Instant::now();
    let scanner = tools.title_scanner_digest();
    let mut demand = store
        .dv_title_demands(&scanner, 0, now_ms())
        .await
        .expect("demands")
        .into_iter()
        .find(|demand| demand.file_id == id)
        .expect("demand");
    demand.probe_revision = store
        .bind_dv_title_demand(demand.probe_revision, &scanner, 1, 1_000)
        .await
        .expect("bind")
        .expect("bound");
    use sha2::{Digest, Sha256};
    let request = hex::encode(Sha256::digest(
        serde_json::to_vec(&("dv-title-v1", id, demand.probe_revision, &scanner))
            .expect("identity"),
    ));
    let file = store.get_file(id).await.expect("file").expect("file");
    let now = now_ms();
    let outcome = store
        .enqueue_job(EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload: JobPayload::DvTitleScan {
                file_id: id,
                source_size: file.size,
                source_mtime: file.mtime,
                probe_revision: demand.probe_revision,
                scanner_digest: scanner.clone(),
            },
            dedupe_key: format!("dv-title:{request}"),
            priority: 0,
            not_before_ms: now,
            now_ms: now,
            request: JobRequest {
                scope: "dv-title".into(),
                request_id: request.clone(),
                request_digest: request,
                consumer_kind: "dv_title_scan".into(),
                consumer_ref: id.to_string(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("enqueue");
    let EnqueueOutcome::Accepted { job_id, .. } = outcome else {
        panic!("title job not accepted: {outcome:?}");
    };
    let candidate = store
        .background_job(&job_id)
        .await
        .expect("job")
        .expect("job");
    let (job, deadline) = crate::background_jobs::claim_with_resolution(
        store.as_ref(),
        &candidate,
        ClaimJob {
            job_id: job_id.clone(),
            expected_revision: candidate.revision,
            node_id: state.node_id.clone(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::DvTitleScan,
            payload_version: 1,
            now_ms: now,
            dispatched_at_ms: now,
        },
    )
    .await
    .expect("claim")
    .expect("claimed");
    let active = ActiveBackgroundJob::start(
        Arc::clone(&store),
        Arc::new(plurx_core::cluster::coordination::UnclusteredJobAuthority),
        job.token.clone().expect("token"),
        deadline,
        JobKind::DvTitleScan,
    )
    .await
    .expect("active job");
    let admission = state
        .transcode
        .admit_dv_title(false)
        .await
        .expect("title admission");
    let published = execute(
        state.clone(),
        file,
        demand,
        None,
        tools,
        admission,
        job,
        active,
        CancellationToken::new(),
        Default::default(),
        false,
    )
    .await;
    assert!(published, "the title job published");
    let file = store.get_file(id).await.expect("file").expect("file");
    let stored = store
        .get_file_probe_json(id)
        .await
        .expect("probe")
        .expect("probe");
    let identity = state
        .transcode
        .fel_identity(&scanner)
        .await
        .expect("identity");
    let q::VerdictState::Current(verdict) =
        q::verdict_state(Some(&stored), file.size, file.mtime, &identity)
    else {
        panic!("no FEL verdict stored by the title job");
    };
    println!(
        "FEL qualification via the title job: {} seconds={} verdict={}",
        source.display(),
        started.elapsed().as_secs(),
        serde_json::to_string(&verdict).expect("JSON")
    );
}

#[cfg(test)]
fn stored_title() -> TitleDemand {
    let stats = serde_json::json!({
        "schema": 1, "complete": true, "decoded_frames": 3, "valid_l1_frames": 3,
        "missing_l1_frames": 0, "invalid_l1_frames": 0, "max_l1_pq": 3000,
        "mastering_luminance": {"state": "unknown"}, "mastering_primaries": {"state": "unknown"}
    });
    TitleDemand {
        queued_job_id: None,
        active_job_id: None,
        fel_head_target: None,
        fel_head_recipe: None,
        playback_requested: false,
        scanner_digest: None,
        scanner_generation: 1,
        aggregate_current: true,
        playback_recipes: Vec::new(),
        file_id: 9,
        probe_revision: 7,
        source_size: 1,
        source_mtime: 1,
        probe_json: serde_json::json!({
            "streams": [],
            plurx_core::scan::dv_title::PROBE_FIELD: stats,
        })
        .to_string(),
    }
}

/// Prepare is maintenance-class work aimed at one title: it takes ordinary
/// admission, never the viewer companion class, and leaves live and
/// other-node FEL demands to their own turns.
#[test]
fn prepared_dispatch_uses_ordinary_admission_and_skips_viewer_demand() {
    assert!(TitleDispatch::Playback.viewer());
    for dispatch in [
        TitleDispatch::Prepared(9),
        TitleDispatch::NativePrewarm(9),
        TitleDispatch::Requalify(9),
        TitleDispatch::Maintenance,
    ] {
        assert!(
            !dispatch.viewer(),
            "only live viewers take foreground admission"
        );
    }
    assert!(ordinary_turn_may_take(&stored_title(), "node-a"));
    let live = TitleDemand {
        playback_requested: true,
        ..stored_title()
    };
    assert!(!ordinary_turn_may_take(&live, "node-a"));
    let elsewhere = TitleDemand {
        fel_head_target: Some("node-b".into()),
        ..stored_title()
    };
    assert!(!ordinary_turn_may_take(&elsewhere, "node-a"));
    // The prepared arm is a targeted lookup with no native FEL head request.
    let source = include_str!("title_work.rs");
    let arm = source
        .split("TitleDispatch::Prepared(file_id) => {")
        .nth(1)
        .and_then(|rest| rest.split("TitleDispatch::Maintenance =>").next())
        .expect("prepared dispatch arm");
    assert!(arm.contains("dv_title_demand_for_file"));
    assert!(!arm.contains("queue_missing_native_fel_head"));
}

/// A sweep's reopen names no recipe, so it measures the one this node runs
/// when it is claimed; a viewer's head keeps the exact recipe it asked for.
#[cfg(target_os = "linux")]
#[test]
fn a_reopen_measures_the_recipe_its_node_runs_now() {
    use super::super::fel_qualification::MaintenanceRecipe;
    let reopen = TitleDemand {
        fel_head_target: Some("node-a".into()),
        ..stored_title()
    };
    assert!(matches!(
        maintenance_recipe(&reopen, false),
        MaintenanceRecipe::Native(None)
    ));
    let viewer = TitleDemand {
        fel_head_recipe: Some("recipe".into()),
        ..reopen
    };
    assert!(matches!(
        maintenance_recipe(&viewer, false),
        MaintenanceRecipe::Native(Some("recipe"))
    ));
    assert!(matches!(
        maintenance_recipe(&stored_title(), true),
        MaintenanceRecipe::Native(None)
    ));
    assert!(matches!(
        maintenance_recipe(&stored_title(), false),
        MaintenanceRecipe::PendingOrNative
    ));
}

/// A Requalify turn claims its own reopen, or a queued job for no node in
/// particular that needs no whole-title read; never another node's, a
/// viewer's, or a job that is not queued.
#[cfg(target_os = "linux")]
#[test]
fn a_requalify_turn_takes_its_reopen_or_an_untargeted_queued_job() {
    let queued = TitleDemand {
        queued_job_id: Some("m7".into()),
        ..stored_title()
    };
    assert!(requalify_turn_may_take(&queued, "node-a"));
    assert!(!requalify_turn_may_take(&stored_title(), "node-a"));
    for refused in [
        TitleDemand {
            aggregate_current: false,
            ..queued.clone()
        },
        TitleDemand {
            playback_requested: true,
            ..queued.clone()
        },
        TitleDemand {
            fel_head_target: Some("node-b".into()),
            ..queued.clone()
        },
    ] {
        assert!(!requalify_turn_may_take(&refused, "node-a"));
    }
    let own = TitleDemand {
        fel_head_target: Some("node-a".into()),
        ..stored_title()
    };
    assert!(requalify_turn_may_take(&own, "node-a"));
}

/// A Requalify turn that borrowed an M7 job goes back to the queue with its
/// aggregate however its measurement ended, under the code that says how; it
/// never runs the M7 evaluation.
#[cfg(target_os = "linux")]
#[test]
fn a_borrowed_job_is_handed_back_after_its_verdict() {
    let demand = stored_title();
    let stats = plurx_core::scan::dv_title::DvTitleStats::from_probe_json(&demand.probe_json)
        .expect("aggregate");
    let output = TitleOutput {
        file_id: demand.file_id,
        probe_revision: demand.probe_revision,
        source_size: demand.source_size,
        source_mtime: demand.source_mtime,
        scanner_digest: "a".repeat(64),
        stats,
    };
    for (end, owed, code, delay) in [
        (QualifyEnd::Stored, false, CONTINUATION, 1_000),
        (QualifyEnd::Stored, true, "fel_recipe_pending", 5_000),
        (QualifyEnd::Failed, false, "fel_qualification_failed", 5_000),
    ] {
        let JobSettlement::Yield {
            error_code,
            not_before_ms,
            checkpoint: Some(checkpoint),
        } = hand_back(end, owed, "title_interrupted", Some(&output), 5)
        else {
            panic!("a borrowed job is not settled");
        };
        assert_eq!(error_code.as_deref(), Some(code));
        assert_eq!(not_before_ms, 5 + delay);
        assert_eq!(checkpoint["fel_title_aggregate"]["file_id"], 9);
    }
    let source = include_str!("title_work.rs");
    assert!(source.contains("let verdict_only = requalify && demand.fel_head_target.is_none();"));
    // Borrowed, it is handed back whatever the measurement did.
    assert!(source.contains("let handed_back = verdict_only.then(|| {"));
    let back = source
        .find("if handed_back.is_some() {")
        .expect("hands back");
    assert!(back < source.find("super::m7_title::evaluate(").expect("M7"));
}

/// `qualify_owned` reports how the admitted measurement ended: its result,
/// and for an error whether the step's own token was cancelled.
#[cfg(target_os = "linux")]
#[test]
fn the_qualification_step_reports_how_it_ended() {
    use crate::source_probe::fel_qualification::Qualification;
    let verdict = plurx_core::transcode::dv_fel_qualification::FelVerdict {
        schema: 1,
        identity: "recipe".into(),
        source_size: 1,
        source_mtime: 1,
        admitted: true,
        served_mean: 0.0,
        dropped_mean: 0.0,
        served_p99: 0.0,
        dropped_p99: 0.0,
        p99_tolerance: 0.0,
        measured_at_ms: 1,
        windows: Vec::new(),
        derived_from: None,
        refused: None,
    };
    for cancelled in [false, true] {
        // A result that arrived stands, whatever stopped the turn afterwards.
        for (outcome, end) in [
            (Qualification::Stored(verdict.clone()), QualifyEnd::Stored),
            (Qualification::NotDue, QualifyEnd::NotDue),
            (Qualification::NotMeasurable, QualifyEnd::NotMeasurable),
            (Qualification::Busy, QualifyEnd::Busy),
            (Qualification::OverBudget, QualifyEnd::OverBudget),
        ] {
            assert_eq!(qualify_end(&Ok(outcome), cancelled), end);
        }
    }
    let failed = Err("the renderer exited".to_owned());
    assert_eq!(qualify_end(&failed, false), QualifyEnd::Failed);
    assert_eq!(qualify_end(&failed, true), QualifyEnd::Interrupted);
    // The step's own token decides, and the result is what the turn carries.
    let source = include_str!("title_work.rs");
    let owned = source
        .split("async fn qualify_owned(")
        .nth(1)
        .and_then(|body| {
            body.split("\n/// A viewer's bounded quality receipt")
                .next()
        })
        .expect("qualify_owned");
    assert!(owned.contains("let qualification = cancel.child_token();"));
    assert!(owned
        .trim_end()
        .ends_with("qualify_end(&result, qualification.is_cancelled())\n}"));
}

/// A viewer's turn hands back like a borrowed one, on what its measurement
/// did and on what is still pending for the viewer's own recipes; a turn the
/// scheduler stopped keeps the scheduler's reason and reads nothing more.
#[cfg(target_os = "linux")]
#[test]
fn a_viewer_turn_hands_back_on_how_its_measurement_ended() {
    let source = include_str!("title_work.rs");
    let viewer = source
        .split("if let Ok((TitleAcquisition::QualificationOnly(reused), end)) = result {")
        .nth(1)
        .and_then(|body| body.split("let mut published = false;").next())
        .expect("viewer path");
    assert!(viewer.contains("let owed = !interrupted"));
    assert!(viewer.contains("Some(demand.playback_recipes.as_slice())"));
    assert!(viewer.contains("hand_back("));
    assert!(!viewer.contains("not_before_ms"));
    for (end, owed, code, delay) in [
        (QualifyEnd::Stored, false, CONTINUATION, 1_000),
        (QualifyEnd::NotDue, false, CONTINUATION, 1_000),
        (QualifyEnd::Failed, true, "fel_qualification_failed", 5_000),
        (QualifyEnd::Busy, true, "fel_measurement_busy", 5_000),
        (
            QualifyEnd::OverBudget,
            true,
            "fel_measurement_over_budget",
            5_000,
        ),
        (QualifyEnd::Failed, false, "fel_qualification_failed", 5_000),
        (
            QualifyEnd::NotMeasurable,
            true,
            "fel_qualification_unavailable",
            5_000,
        ),
        (
            QualifyEnd::Interrupted,
            false,
            "title_playback_released",
            1_000,
        ),
    ] {
        let JobSettlement::Yield {
            error_code,
            not_before_ms,
            checkpoint: None,
        } = hand_back(end, owed, "title_playback_released", None, 7)
        else {
            panic!("a viewer's turn without an aggregate carries none");
        };
        assert_eq!(error_code.as_deref(), Some(code), "{end:?}, owed {owed}");
        assert_eq!(not_before_ms, 7 + delay, "{end:?}, owed {owed}");
    }
    // A viewer's request this node would decline at once is not claimed.
    let eligible = source
        .split("async fn eligible_file(")
        .nth(1)
        .and_then(|body| body.split("async fn reopen_stale_m7_titles(").next())
        .expect("eligible_file");
    assert!(eligible.contains("if !exact || !viewer_request_measurable(state, demand).await? {"));
}

/// A stale-FEL title is requested and claimed in the same turn: the arm asks
/// for the measurement (never the prewarm's rendered head) and takes only the
/// demand reopened for this node. A reopen already queued here is claimed
/// without requesting again (a refused claim retries every backoff and the
/// request is a replicated write). A title reopened only for other work
/// (another node's reopen, an ordinary title scan) or not at all waits the
/// long retry instead of re-running the turn every backoff.
#[cfg(target_os = "linux")]
#[test]
fn requalify_dispatch_requests_and_claims_its_own_reopen_in_one_turn() {
    let source = include_str!("title_work.rs");
    let arm = source
        .split("TitleDispatch::Requalify(file_id) => {")
        .nth(1)
        .and_then(|rest| rest.split("TitleDispatch::Prepared(file_id) => {").next())
        .expect("requalify dispatch arm");
    let first = arm
        .find("dv_title_demand_for_file")
        .expect("the turn reads its title first");
    let guard = arm
        .find("if open.is_none() {")
        .expect("requests only for a settled title");
    let request = arm
        .find("request_native_fel_measurement")
        .expect("the turn requests the measurement");
    let lookup = arm
        .rfind("dv_title_demand_for_file")
        .expect("the turn looks up its own demand");
    assert!(first < guard && guard < request && request < lookup);
    // The last argument is render_admitted: measurement only, no rendered head.
    let call: String = arm[request..lookup]
        .split(".await")
        .next()
        .expect("request call")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert!(
        call.ends_with("now_ms(),false,)"),
        "measurement only, no rendered head: {call}"
    );
    assert!(arm.contains("requalify_turn_may_take(demand, &state.node_id)"));
    assert!(!arm.contains("queue_missing_native_fel_head"));
    // Still settled after its request: the long retry. A title open for other
    // work only waits the turn backoff, or the node that lost the race for a
    // shared job would leave its own verdict stale for hours.
    let unrequestable = arm
        .find("fel_requalification_unrequestable(file_id)")
        .expect("an unrequestable title waits the long retry");
    assert!(lookup < unrequestable);
    assert!(arm[lookup..unrequestable].contains("if open.is_none() {"));
    assert!(unrequestable < arm.find("let ours = open.filter").expect("claims last"));
    // The sweep's reopen (render_admitted false) is this node's maintenance
    // work; only the play target's is a viewer's, and lapses with it.
    let native = include_str!("../transcode/manager/native_fel.rs");
    let purpose = native
        .split("purpose: if render_admitted {")
        .nth(1)
        .expect("the request names its purpose");
    let viewer = purpose.find("FelHeadPurpose::Viewer").expect("viewer");
    let sweep = purpose
        .find("FelHeadPurpose::Requalification")
        .expect("sweep");
    assert!(viewer < sweep);
    // The stale pass lists titles; it issues no request of its own, honours
    // both switches the request checks, and ends this node's queued reopens
    // only when it cannot measure at all.
    let pass = source
        .split("async fn stale_fel_pass(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("stale FEL pass");
    assert!(pass.contains("list_stale_fel_titles"));
    // A failed VA-API proof is retried beside the loop, not in a turn that
    // holds the background admission a viewer may be waiting for.
    assert!(!source.contains("recheck_hdr10_passthrough_vaapi"));
    let runner = include_str!("../source_probe.rs");
    let recheck = runner
        .find("transcode.recheck_hdr10_passthrough_vaapi().await")
        .expect("retries a failed device proof");
    assert!(runner[..recheck].ends_with("drop(tokio::spawn(async move {\n                "));
    assert!(!pass.contains("request_native_fel_measurement"));
    let retire = pass
        .find("retire_dv_fel_requalification(&state.node_id")
        .expect("retires its own reopens");
    assert!(pass[..retire].contains("None =>"));
    let listing = source
        .split("async fn stale_fel_listing(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("stale FEL listing");
    assert!(listing.contains("(keys::DV_FEL_REENCODE, false)"));
    assert!(listing.contains("(keys::DV_CONVERT, true)"));
    assert!(!listing.contains("return;"), "every exit yields a listing");
    // Only incapacity and a switch turned off say "cannot measure"; a
    // failed read retries next pass and ends nothing.
    assert_eq!(listing.matches("return None").count(), 2);
}

/// A Requalify turn starts only at the ordinary maintenance boundary (after
/// the probe pass, with no probe page pending), alternating with the walk,
/// and a yielded turn keeps its reopen for the next one.
#[cfg(target_os = "linux")]
#[test]
fn requalify_turns_wait_for_the_probe_boundary_and_resume_after_a_yield() {
    let source = include_str!("../source_probe.rs");
    let requalify = source
        .find("title_work::TitleDispatch::Requalify(file_id)")
        .expect("requalify dispatch");
    let boundary = source
        .find("&& cursor.is_none()\n            && !yielded\n            && !published")
        .expect("maintenance boundary");
    let probes = source
        .find("let published = if ordinary_idle")
        .expect("probe pass");
    let maintenance = source
        .find("title_work::TitleDispatch::Maintenance")
        .expect("maintenance dispatch");
    assert!(probes < boundary && boundary < requalify && requalify < maintenance);
    assert_eq!(source.matches("TitleDispatch::Requalify(").count(), 1);
    let turn = &source[requalify..maintenance];
    assert!(turn.contains("prefer_requalify = work.is_none();"));
    assert!(source[boundary..requalify]
        .contains("if !prefer_requalify {\n                    prefer_requalify = true;"));
    // The pass that fills the listing runs before the turn is chosen, never
    // inside a maintenance turn that goes on to claim another title: a
    // restarted node's first turn would otherwise go to that title.
    let refresh = source
        .find("title_work::refresh_stale_fel_titles(&state)")
        .expect("stale listing refresh");
    let next = source
        .find("state.transcode.next_fel_requalification()")
        .expect("requalify listing read");
    assert!(boundary < refresh && refresh < next && next < requalify);
    // A refused title gives way to the next listed one before maintenance.
    assert!(source[refresh..next].contains("for _ in 0..REQUALIFY_TRIES_PER_TURN"));
    let work = include_str!("title_work.rs");
    assert_eq!(work.matches("stale_fel_pass(state, &tools").count(), 1);
    let pass = work
        .split("async fn refresh_stale_fel_titles(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("stale listing refresh body");
    let started = pass
        .find("fel_stale_pass_started()")
        .expect("spends the interval");
    assert!(pass.contains("stale_fel_pass(state, &tools"));
    assert!(
        !pass[started..].contains("return"),
        "only a started pass spends it"
    );
    let yielded = source
        .find("fel_requalification_yielded(file_id)")
        .expect("a yielded Requalify keeps its reopen");
    let should_yield = source
        .find("work.should_yield(&state)")
        .expect("title yield");
    assert!(should_yield < yielded && yielded < probes);
}

/// Titles refused in one turn do not end it: each backs off and the next
/// listed one is offered, until one can start.
#[cfg(target_os = "linux")]
#[test]
fn a_requalify_turn_passes_over_titles_whose_disk_is_busy() {
    use crate::transcode::fel_requalification::FelRequalification;
    let now = std::time::Instant::now();
    let mut listed = FelRequalification::default();
    listed.replace(vec![6781, 8018, 9], now);
    let mut offered = Vec::new();
    for _ in 0..super::super::REQUALIFY_TRIES_PER_TURN {
        let Some(file_id) = listed.next(now) else {
            break;
        };
        offered.push(file_id);
        if file_id == 9 {
            listed.attempted(file_id, now);
            break;
        }
        listed.defer(file_id, now);
    }
    assert_eq!(offered, [6781, 8018, 9]);
}

/// The dispatcher's read finds a standing request and backs off a title this
/// node could not start, without forgetting the request.
#[tokio::test]
async fn prepared_cursor_reads_requests_and_backs_off_a_title_it_could_not_start() {
    use plurx_core::store::dv_title_jobs::{PrepareTitleOutcome, PrepareTitleRequest};
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = store
        .create_library(&NewLibrary {
            name: "Prepared".into(),
            kind: LibraryKind::Movies,
            paths: vec!["/prepared".into()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Prepared".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let probe = ProbeResult {
        container: Some("mkv".into()),
        video_codec: Some("hevc".into()),
        dolby_vision: DolbyVisionFacts {
            profile: Some(7),
            rpu_present: Some(true),
            ..Default::default()
        },
        raw_json: Some(r#"{"streams":[]}"#.into()),
        ..Default::default()
    };
    let file = store
        .upsert_file(item, "/prepared/title.mkv", 100, 1, &probe)
        .await
        .expect("DV file");
    // An ordinary probe publication of the same source.
    store
        .upsert_file(item, "/prepared/title.mkv", 100, 1, &probe)
        .await
        .expect("fresh probe");
    let mut cursor = PreparedCursor::default();
    assert_eq!(
        cursor.next(store.as_ref(), 1_000).await.expect("read"),
        None
    );
    let outcome = store
        .request_dv_title_prepare(PrepareTitleRequest {
            file_id: file,
            source_size: 100,
            source_mtime: 1,
            now_ms: 1_000,
            ttl_ms: 60_000,
            limit: 4,
        })
        .await
        .expect("prepare");
    assert_eq!(outcome, PrepareTitleOutcome::Requested { until_ms: 61_000 });
    assert_eq!(
        cursor.next(store.as_ref(), 1_000).await.expect("read"),
        Some(file)
    );
    cursor.defer(file);
    for _ in 0..2 {
        assert_eq!(
            cursor.next(store.as_ref(), 1_000).await.expect("read"),
            None,
            "a deferred title waits out its backoff"
        );
    }
    assert_eq!(
        store
            .dv_title_prepare_until(file, 1_000)
            .await
            .expect("lookup"),
        Some(61_000),
        "backing off keeps the request"
    );
    assert_eq!(
        cursor.next(store.as_ref(), 61_000).await.expect("read"),
        None,
        "an expired request is not dispatched"
    );
}

/// A job settles with a stored aggregate only when its bind left the
/// generation where the document was read; a moved generation reads the file.
#[test]
fn a_moved_generation_reuses_no_stored_aggregate() {
    let demand = stored_title();
    let reused = reusable_aggregate(&demand, 7).expect("same generation");
    assert_eq!(reused.decoded_frames, 3);
    assert_eq!(reused.max_l1_pq, Some(3000));
    assert_eq!(reusable_aggregate(&demand, 8), None);
    let retained = TitleDemand {
        aggregate_current: false,
        ..stored_title()
    };
    assert_eq!(reusable_aggregate(&retained, 7), None);
    let unscanned = TitleDemand {
        probe_json: r#"{"streams":[]}"#.into(),
        ..stored_title()
    };
    assert_eq!(reusable_aggregate(&unscanned, 7), None);
}

/// Discovery decides reuse from the generation its own bind returned, and
/// only then rebinds the demand it carries to the job.
#[test]
fn title_discovery_reuses_by_generation() {
    let source = include_str!("title_work.rs");
    let bind = source
        .find(".bind_dv_title_demand(demand.probe_revision, &scanner, generation, now_ms())")
        .expect("bind");
    let reuse = source
        .find("let reused = reusable_aggregate(&demand, revision);")
        .expect("reuse");
    let moved = source
        .find("demand.probe_revision = revision;")
        .expect("rebind");
    assert!(bind < reuse && reuse < moved);
    // A reusable generation aggregate replaces the title scan in every mode.
    assert!(source.contains(
        "match reused {\n            Some(stats) => Ok(stats),\n            None => scan.await,"
    ));
}

#[tokio::test]
async fn live_title_qualification_publishes_its_receipt_without_polling_full_scan() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let visible = AtomicBool::new(false);
    let acquired = acquire_title(
        TitleAcquisitionMode::Playback,
        None,
        async { panic!("a live qualification must not read the whole title") },
        async {
            visible.store(true, Ordering::Release);
            QualifyEnd::Stored
        },
    )
    .await
    .expect("bounded qualification");
    assert!(
        visible.load(Ordering::Acquire),
        "receipt is visible before continuation"
    );
    assert!(
        matches!(
            acquired,
            (
                TitleAcquisition::QualificationOnly(None),
                QualifyEnd::Stored
            )
        ),
        "bounded quality never fabricates complete-title statistics"
    );
    let stats = reusable_aggregate(&stored_title(), 7).expect("existing aggregate");
    let acquired = acquire_title(
        TitleAcquisitionMode::Playback,
        Some(stats),
        async { panic!("a stored aggregate does not turn live work into a scan") },
        async { QualifyEnd::Failed },
    )
    .await
    .expect("qualification preserves aggregate");
    let (TitleAcquisition::QualificationOnly(Some(retained)), QualifyEnd::Failed) = acquired else {
        panic!("live work must leave a maintenance continuation");
    };
    assert_eq!(retained, stats);
}

#[tokio::test]
async fn ordinary_title_acquisition_scans_before_qualification_and_preserves_errors() {
    let order = std::sync::Mutex::new(Vec::new());
    let stats = reusable_aggregate(&stored_title(), 7).expect("aggregate");
    let acquired = acquire_title(
        TitleAcquisitionMode::Maintenance,
        None,
        async {
            order.lock().expect("order").push("scan");
            Ok(stats)
        },
        async {
            order.lock().expect("order").push("qualify");
            QualifyEnd::Busy
        },
    )
    .await
    .expect("maintenance");
    assert!(matches!(
        acquired,
        (TitleAcquisition::Complete(_), QualifyEnd::Busy)
    ));
    assert_eq!(*order.lock().expect("order"), vec!["scan", "qualify"]);
    let failed = acquire_title(
        TitleAcquisitionMode::Maintenance,
        None,
        async { Err(TitleScanError::from("source changed")) },
        async { panic!("failed source acquisition cannot qualify") },
    )
    .await;
    assert!(matches!(failed, Err(TitleScanError::Failed(error)) if error == "source changed"));
    let interrupted = acquire_title(
        TitleAcquisitionMode::Maintenance,
        None,
        async { Err(TitleScanError::SourceInterrupted("read".into())) },
        async { panic!("an interrupted acquisition cannot qualify") },
    )
    .await;
    assert!(matches!(
        interrupted,
        Err(TitleScanError::SourceInterrupted(_))
    ));
}

#[test]
fn title_scanner_verdict_separates_source_interruption_from_file_refusal() {
    use super::super::dv_title::{scanner_verdict, SourceRead};
    use std::os::unix::process::ExitStatusExt;
    let output = |raw: i32, stdout: &[u8], stderr: &[u8]| {
        Ok(plurx_core::process::bounded::Output {
            status: std::process::ExitStatus::from_raw(raw),
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
        })
    };
    // Readable input: success returns the aggregate bytes.
    assert_eq!(
        scanner_verdict(output(0, b"{}", b""), SourceRead::Clean).expect("aggregate"),
        b"{}".to_vec()
    );
    // A failure that names no content refusal keeps its exit status and the
    // end of stderr, and stays a charged, retried failure.
    let long = format!("{}\nfatal: no RPU in frame 9\n", "noise ".repeat(400));
    let Err(TitleScanError::Failed(reason)) =
        scanner_verdict(output(256, b"", long.as_bytes()), SourceRead::Clean)
    else {
        panic!("a non-zero exit without a content refusal is not a verdict");
    };
    assert!(reason.contains("exit status: 1"), "{reason}");
    assert!(reason.contains("fatal: no RPU in frame 9"), "{reason}");
    assert!(!reason.contains('\n'));
    assert!(reason.len() < 700, "stderr is bounded: {}", reason.len());
    // The bridge's private capability URL never reaches a log line.
    let Err(TitleScanError::Failed(reason)) = scanner_verdict(
        output(
            256,
            b"",
            b"http://127.0.0.1:41234/0123456789abcdef0123456789abcdef: I/O error",
        ),
        SourceRead::Clean,
    ) else {
        panic!("refusal");
    };
    assert!(
        !reason.contains("0123456789abcdef0123456789abcdef"),
        "{reason}"
    );
    // A failed served read outranks the scanner's own exit, including a
    // success: an aggregate over truncated input must never be trusted.
    // The storage class and the service class stay distinct.
    for raw in [256, 0] {
        assert!(matches!(
            scanner_verdict(output(raw, b"{}", b"short read"), SourceRead::Interrupted),
            Err(TitleScanError::SourceInterrupted(reason)) if reason.contains("short read")
        ));
        assert!(matches!(
            scanner_verdict(output(raw, b"{}", b"short read"), SourceRead::StorageFailed),
            Err(TitleScanError::SourceReadFailed(reason)) if reason.contains("short read")
        ));
    }
    assert!(matches!(
        scanner_verdict(
            Err(std::io::Error::other("deadline")),
            SourceRead::Interrupted
        ),
        Err(TitleScanError::SourceInterrupted(_))
    ));
    assert!(matches!(
        scanner_verdict(Err(std::io::Error::other("deadline")), SourceRead::Clean),
        Err(TitleScanError::Failed(reason)) if reason.contains("deadline")
    ));
}

/// Production refusals seen on the fleet after #1856: only the scanner's
/// exit-1 refusal line naming a content check over clean reads is a verdict.
#[test]
fn title_content_refusal_is_a_verdict_and_environment_refusals_are_not() {
    use super::super::dv_title::{scanner_verdict, SourceRead};
    use std::os::unix::process::ExitStatusExt;
    let output = |raw: i32, stderr: &str| {
        Ok(plurx_core::process::bounded::Output {
            status: std::process::ExitStatus::from_raw(raw),
            stdout: Vec::new(),
            stderr: stderr.as_bytes().to_vec(),
        })
    };
    let endpoint =
        "DV title scan refused: independent complete selected-video endpoint unavailable\n";
    let Err(TitleScanError::Refused(reason)) =
        scanner_verdict(output(256, endpoint), SourceRead::Clean)
    else {
        panic!("an untagged Matroska endpoint refusal is a verdict on the bytes");
    };
    assert!(reason.contains("exit status: 1"), "{reason}");
    assert!(reason.contains("endpoint unavailable"), "{reason}");
    // A demuxer warning before the refusal line does not hide it.
    assert!(matches!(
        scanner_verdict(
            output(
                256,
                "[matroska,webm @ 0x5bec3b432040] File ended prematurely\n\
                 DV title scan refused: contiguous decoded title coverage\n"
            ),
            SourceRead::Clean
        ),
        Err(TitleScanError::Refused(_))
    ));
    // Environment refusals, unknown reasons, prefixes of a listed reason,
    // other exit codes and signals all keep the charged retry.
    for (raw, stderr) in [
        (256, "DV title scan refused: source open\n"),
        (256, "DV title scan refused: complete demux EOF\n"),
        (256, "DV title scan refused: bounded demux buffer\n"),
        (256, "DV title scan refused: corrupt demux packet\n"),
        (256, "DV title scan refused: selected HEVC video\n"),
        (
            256,
            "DV title scan refused: held regular title source or private source capability\n",
        ),
        (
            256,
            "DV title scan refused: a reason a newer scanner adds\n",
        ),
        (256, "DV title scan refused: complete selected video\n"),
        (512, endpoint),
        (9, endpoint),
    ] {
        assert!(
            matches!(
                scanner_verdict(output(raw, stderr), SourceRead::Clean),
                Err(TitleScanError::Failed(_))
            ),
            "{raw} {stderr}"
        );
    }
    // A failed served read still outranks a content refusal.
    assert!(matches!(
        scanner_verdict(output(256, endpoint), SourceRead::StorageFailed),
        Err(TitleScanError::SourceReadFailed(_))
    ));
    assert!(matches!(
        scanner_verdict(output(256, endpoint), SourceRead::Interrupted),
        Err(TitleScanError::SourceInterrupted(_))
    ));
}

/// Every listed verdict is a refusal the scanner can actually print, so the
/// list cannot drift from `scan_title.c` without failing here.
#[test]
fn title_content_refusals_name_scanner_checks() {
    let scanner = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tools/dv_processing/scan_title.c"
    ))
    .expect("scanner source");
    for reason in super::super::dv_title::CONTENT_REFUSALS {
        assert!(
            scanner.contains(&format!("\"{reason}\");")),
            "{reason} is not a scan_title.c refusal"
        );
    }
}

#[tokio::test]
async fn interrupted_title_scan_yields_without_charging_but_storage_and_refusal_charge() {
    use plurx_core::store::background_jobs::{JobState, SettleJob};
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let start = now_ms();
    let id = uuid::Uuid::new_v4().to_string();
    store
        .enqueue_job(EnqueueJob {
            id: id.clone(),
            payload: JobPayload::FragmentIndexBuild {
                file_id: 1,
                source_generation: "source:1".to_owned(),
                source_size: 100,
                source_mtime: 1,
                source_sha256: "d".repeat(64),
                cache_key: "c".repeat(64),
                pipeline_digest: "a".repeat(64),
            },
            dedupe_key: "fragment:1".to_owned(),
            priority: 1,
            not_before_ms: start,
            now_ms: start,
            request: JobRequest {
                scope: "user:1".to_owned(),
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: "b".repeat(64),
                consumer_kind: "analysis".to_owned(),
                consumer_ref: "analysis:1".to_owned(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("enqueue");
    let claim = |revision: i64, at: i64| ClaimJob {
        job_id: id.clone(),
        expected_revision: revision,
        node_id: "node-a".to_owned(),
        boot_id: uuid::Uuid::new_v4().to_string(),
        claim_id: uuid::Uuid::new_v4().to_string(),
        kind: JobKind::FragmentIndexBuild,
        payload_version: 1,
        now_ms: at,
        dispatched_at_ms: at,
    };
    let claimed = |outcome| match outcome {
        ClaimOutcome::Claimed { job } => *job,
        outcome => panic!("expected claim, got {outcome:?}"),
    };
    let settle = |token, settlement, at| SettleJob {
        token,
        settlement,
        now_ms: at,
    };

    let first = claimed(store.claim_job(claim(0, start)).await.expect("claim"));
    let interrupted = scan_failure_settlement(
        &TitleScanError::SourceInterrupted("source read failed".into()),
        &id,
        first.failed_attempts,
    );
    assert!(matches!(interrupted, JobSettlement::Yield { .. }));
    let JobSettlement::Yield { not_before_ms, .. } = &interrupted else {
        unreachable!()
    };
    assert!(*not_before_ms > start, "a whole-title reread is backed off");
    assert!(store
        .settle_job(settle(first.token.expect("token"), interrupted, start))
        .await
        .expect("yield"));
    let yielded = store.background_job(&id).await.expect("read").expect("job");
    assert_eq!(yielded.state, JobState::Queued);
    assert_eq!(yielded.failed_attempts, 0, "interruption is not a verdict");
    assert_eq!(
        yielded.last_error_code.as_deref(),
        Some("title_source_interrupted")
    );

    // Reclaim once the yield's backoff has elapsed. The refusal below computes
    // the same uncharged-attempt delay from a later clock, so its retry time is
    // never earlier than this settlement time.
    let later = yielded.not_before_ms;
    let second = claimed(
        store
            .claim_job(claim(yielded.revision, later))
            .await
            .expect("reclaim"),
    );
    let refused = scan_failure_settlement(
        &TitleScanError::Failed("complete-title DV scan failed (exit status: 1)".into()),
        &id,
        second.failed_attempts,
    );
    assert!(store
        .settle_job(settle(second.token.expect("token"), refused, later))
        .await
        .expect("retry"));
    let charged = store.background_job(&id).await.expect("read").expect("job");
    assert_eq!(
        charged.failed_attempts, 1,
        "a file refusal is still charged"
    );
    assert_eq!(
        charged.last_error_code.as_deref(),
        Some("title_scan_failed")
    );

    // A storage read failure (a bad sector) must stay bounded by the attempt
    // limit, so it is charged too, under its own code.
    let third_at = charged.not_before_ms;
    let third = claimed(
        store
            .claim_job(claim(charged.revision, third_at))
            .await
            .expect("third claim"),
    );
    let storage = scan_failure_settlement(
        &TitleScanError::SourceReadFailed("source storage read failed".into()),
        &id,
        third.failed_attempts,
    );
    assert!(matches!(storage, JobSettlement::Retry { .. }));
    assert!(store
        .settle_job(settle(third.token.expect("token"), storage, third_at))
        .await
        .expect("storage retry"));
    let bounded = store.background_job(&id).await.expect("read").expect("job");
    assert_eq!(bounded.failed_attempts, 2, "a storage failure is charged");
    assert_eq!(
        bounded.last_error_code.as_deref(),
        Some("title_source_read_failed")
    );

    // A content refusal of clean, unchanged input is a verdict: it fails the
    // job now instead of rereading the whole title. What that does to a
    // dv_title_scan job and its demand is pinned on every store backend by
    // title_scan_refusal_settles_the_demand_until_the_source_or_scanner_changes.
    let verdict = scan_failure_settlement(
        &TitleScanError::Refused(
            "complete-title DV scan refused (exit status: 1; stderr: DV title scan refused: \
             independent complete selected-video endpoint unavailable)"
                .into(),
        ),
        &id,
        bounded.failed_attempts,
    );
    assert!(matches!(
        verdict,
        JobSettlement::Fail { ref error_code } if error_code == "title_scan_refused"
    ));
}

#[tokio::test]
async fn native_prewarm_precedes_the_whole_title_scan() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let ready = AtomicBool::new(false);
    let stats = reusable_aggregate(&stored_title(), 7).expect("aggregate");
    let acquired = acquire_title(
        TitleAcquisitionMode::NativePrewarm,
        None,
        async {
            assert!(
                ready.load(Ordering::Acquire),
                "head must precede the full scan"
            );
            Ok(stats)
        },
        async {
            ready.store(true, Ordering::Release);
            QualifyEnd::NotDue
        },
    )
    .await
    .expect("native title work");
    assert!(matches!(
        acquired,
        (TitleAcquisition::Complete(_), QualifyEnd::NotDue)
    ));
}

#[tokio::test]
async fn live_title_admission_uses_spare_capacity_and_yields_to_waiting_viewers() {
    use crate::admission::Priority;
    use plurx_core::transcode::{EncoderCaps, Pipeline};
    let dir = crate::test_tempdir().expect("scratch");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "4")
        .await
        .expect("budget");
    let manager = crate::transcode::TranscodeManager::new(
        store,
        dir.path().into(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let admissions = manager.admissions();
    let viewer = admissions
        .try_admit_software(4, 1, Priority::Live)
        .expect("playing viewer");
    assert!(
        manager.admit_dv_title(false).await.is_none(),
        "maintenance yields to playback"
    );
    let qualification = manager
        .admit_dv_title(true)
        .await
        .expect("spare bounded qualification");
    assert_eq!(manager.test_software_threads_in_use(), 2);
    assert!(
        manager.fragment_worker_idle(&qualification),
        "playing is compatible with bounded work"
    );
    let starting = admissions.queue_for_slot(crate::admission::demand_purpose::TEST);
    let second_viewer = admissions
        .try_admit_software(4, 1, Priority::Live)
        .expect("a second viewer that fits starts beside the qualification");
    assert!(
        manager.fragment_worker_idle(&qualification),
        "a live start that got capacity leaves the qualification running"
    );
    drop(starting);
    drop(second_viewer);
    let waiting = admissions.wait_for_slot();
    assert!(
        !manager.fragment_worker_idle(&qualification),
        "waiting viewer reclaims qualification"
    );
    drop(waiting);
    drop(qualification);
    let occupied = admissions
        .try_admit_software(4, 3, Priority::Live)
        .expect("fill remaining capacity");
    assert_eq!(manager.test_software_threads_in_use(), 4);
    assert!(
        manager.admit_dv_title(true).await.is_none(),
        "qualification cannot exceed cap"
    );
    drop(occupied);
    drop(viewer);
    assert_eq!(manager.test_software_threads_in_use(), 0);
}

#[tokio::test]
#[allow(clippy::disallowed_methods)] // A real producer fixture proves physical teardown ownership.
async fn playback_qualification_reclaims_a_disposable_heavy_turn_without_encoder_waiter() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = crate::test_tempdir().expect("scratch");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "4")
        .await
        .expect("budget");
    let manager = Arc::new(crate::transcode::TranscodeManager::new(
        store,
        dir.path().into(),
        plurx_core::transcode::EncoderCaps::default(),
        plurx_core::transcode::Pipeline::Cpu,
    ));
    let admission = Arc::new(
        manager
            // An ordinary index pass declares no bound, so it holds the
            // whole software budget while it runs.
            .admit_fragment(crate::fragment_admission::UNBOUNDED_MAINTENANCE_THREADS)
            .await
            .expect("ordinary local-index admission"),
    );
    let mut child = tokio::process::Command::new("sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .expect("live producer");
    assert!(child.try_wait().expect("producer state").is_none());
    let reaped = Arc::new(AtomicBool::new(false));
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (stopping_tx, stopping_rx) = tokio::sync::oneshot::channel();
    let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
    let index = tokio::spawn({
        let manager = Arc::clone(&manager);
        let reaped = Arc::clone(&reaped);
        async move {
            let original = crate::fragment_admission::OriginalDisposableSourceRead::register(
                Arc::clone(&admission),
            )
            .expect("disposable registration");
            let cancel = original.cancellation();
            let build = original.run(async move {
                let cancel =
                    plurx_core::process::bounded::cancellation().expect("inherited cancellation");
                let _ = started_tx.send(());
                cancel.cancelled().await;
                child.start_kill().expect("signal producer stop");
                let _ = stopping_tx.send(());
                // A kill request is not a reap acknowledgment. Keep ownership
                // while the physical producer/companion cleanup is pending.
                let _ = ack_rx.await;
                child.wait().await.expect("physically reap producer");
                reaped.store(true, Ordering::Release);
            });
            let build = plurx_core::process::bounded::cancellable(cancel.clone(), build);
            tokio::pin!(build);
            let result = tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    let _ = build.await;
                    None
                },
                () = async {
                    while !manager.fragment_must_yield(&admission) {
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                } => {
                    cancel.cancel();
                    let _ = build.await;
                    None
                },
                result = &mut build => Some(result),
            };
            drop(admission);
            result
        }
    });
    tokio::time::timeout(crate::admission::QUEUE_WAIT, started_rx)
        .await
        .expect("producer starts")
        .expect("started");
    let qualification = tokio::spawn({
        let manager = Arc::clone(&manager);
        async move { manager.admit_dv_title(true).await }
    });
    tokio::time::timeout(crate::admission::QUEUE_WAIT, stopping_rx)
        .await
        .expect("index observes pressure")
        .expect("stop signalled");
    assert!(
        !qualification.is_finished(),
        "the heavy lane cannot pass a pending physical cleanup"
    );
    assert_eq!(
        manager.test_software_threads_in_use(),
        4,
        "the old CPU claim remains held"
    );
    assert!(!reaped.load(Ordering::Acquire));
    let _ = ack_tx.send(());
    assert!(tokio::time::timeout(crate::admission::QUEUE_WAIT, index)
        .await
        .expect("cleanup completes")
        .expect("index task")
        .is_none());
    let qualified = tokio::time::timeout(crate::admission::QUEUE_WAIT, qualification)
        .await
        .expect("qualification receives released lane")
        .expect("qualification task")
        .expect("bounded admission");
    assert!(reaped.load(Ordering::Acquire), "reap precedes lane handoff");
    assert_eq!(manager.test_software_threads_in_use(), 1);
    drop(qualified);
}

#[tokio::test]
async fn qualification_pressure_does_not_preempt_speech_and_cleans_up_on_cancel() {
    let dir = crate::test_tempdir().expect("scratch");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "4")
        .await
        .expect("budget");
    let manager = Arc::new(crate::transcode::TranscodeManager::new(
        store,
        dir.path().into(),
        plurx_core::transcode::EncoderCaps::default(),
        plurx_core::transcode::Pipeline::Cpu,
    ));
    let speech = manager
        .admit_speech()
        .await
        .expect("caption speech admission");
    let mut waiters = manager.subscribe_playback_qualification_waiters();
    let qualification = tokio::spawn({
        let manager = Arc::clone(&manager);
        async move { manager.admit_dv_title(true).await }
    });

    tokio::time::timeout(
        crate::admission::QUEUE_WAIT,
        waiters.wait_for(|count| *count == 1),
    )
    .await
    .expect("qualification wait is bounded")
    .expect("qualification waiter counter remains open");
    assert!(manager.fragment_worker_idle(&speech));
    assert!(manager.speech_capacity_available(&speech));

    qualification.abort();
    assert!(matches!(qualification.await, Err(error) if error.is_cancelled()));
    tokio::time::timeout(
        crate::admission::QUEUE_WAIT,
        waiters.wait_for(|count| *count == 0),
    )
    .await
    .expect("cancelled waiter removes its pressure")
    .expect("qualification waiter counter remains open");
    drop(speech);

    let held_qualification = manager
        .admit_dv_title(true)
        .await
        .expect("first playback qualification holds the heavy lane");
    let mut peer_waiters = manager.subscribe_playback_qualification_waiters();
    let peer_qualification = tokio::spawn({
        let manager = Arc::clone(&manager);
        async move { manager.admit_dv_title(true).await }
    });
    tokio::time::timeout(
        crate::admission::QUEUE_WAIT,
        peer_waiters.wait_for(|count| *count == 1),
    )
    .await
    .expect("peer qualification wait is bounded")
    .expect("qualification waiter counter remains open");
    assert!(manager.fragment_worker_idle(&held_qualification));
    peer_qualification.abort();
    assert!(matches!(peer_qualification.await, Err(error) if error.is_cancelled()));
    tokio::time::timeout(
        crate::admission::QUEUE_WAIT,
        peer_waiters.wait_for(|count| *count == 0),
    )
    .await
    .expect("cancelled peer removes its pressure")
    .expect("qualification waiter counter remains open");
    drop(held_qualification);

    let maintenance = manager
        .admit_fragment(1)
        .await
        .expect("maintenance can resume after pressure and holder clear");
    drop(maintenance);
}

/// The admitted-probe loop keeps a title attempt's row fresh while a phase
/// runs, but the stage stays the one the attempt reported: the loop used to
/// rewrite every row it carried to the media probe's "probing" four times a
/// second. When the attempt's guard goes, its row goes with it.
#[cfg(feature = "test-support")]
pub async fn admitted_title_phase_keeps_its_stage_while_the_probe_loop_refreshes_it<F>(
    store: Arc<dyn Store>,
    job_id: String,
    active: ActiveBackgroundJob,
    fixture: impl FnOnce(Arc<dyn Store>, &std::path::Path) -> (Arc<dyn super::super::ProbeJobs>, F),
) where
    F: Fn() -> Vec<(String, i64, i64)>,
{
    use crate::analysis_progress::dv_title_stage as stage;
    use plurx_core::transcode::{EncoderCaps, Pipeline};
    use std::time::Duration;
    let fence = active.fence();
    let dir = crate::test_tempdir().expect("scratch");
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&store),
        dir.path().into(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let admission = Arc::new(manager.admit_fragment(1).await.expect("admission"));
    let (probe_jobs, snapshot) = fixture(store, dir.path());
    let token = plurx_core::store::background_jobs::JobToken {
        job_id,
        node_id: "node".into(),
        boot_id: uuid::Uuid::new_v4().to_string(),
        claim_id: uuid::Uuid::new_v4().to_string(),
        fence: 1,
        revision: 1,
        lease_expires_ms: now_ms() + 30_000,
    };
    let progress = probe_jobs.start_title_progress(&token, 9);
    let observed = super::super::run_source_admitted_probe(
        &manager,
        &admission,
        &CancellationToken::new(),
        &CancellationToken::new(),
        Some(progress.as_ref()),
        &fence,
        || async { true },
        async {
            report_stage(Some(progress.as_ref()), stage::SCANNING);
            let reported = snapshot().remove(0).1;
            tokio::time::sleep(Duration::from_millis(900)).await;
            Ok::<_, ()>((reported, snapshot().remove(0)))
        },
    )
    .await;
    let (reported, (phase, updated_at_ms, elapsed_ms)) = observed.expect("phase ran");
    assert_eq!(phase, stage::SCANNING);
    assert!(
        updated_at_ms >= reported + 250,
        "the loop refreshed the row: {phase} at {updated_at_ms}"
    );
    assert!(elapsed_ms >= 900, "{phase}: {elapsed_ms}ms");
    drop(progress);
    assert!(snapshot().is_empty());
    active.finish().await;
}

/// A viewer that needs the node takes a parked title scan's CPU. The scan
/// keeps the heavy lane, so no other background job starts into the lent
/// capacity, and it takes its CPU back only once the node is idle again. A
/// viewer's caption speech or qualification, which need that lane, refuse
/// the park.
#[tokio::test]
async fn a_parked_title_scan_lends_its_capacity_and_takes_it_back_when_idle() {
    use crate::admission::Priority;
    use plurx_core::transcode::{EncoderCaps, Pipeline};
    let dir = crate::test_tempdir().expect("scratch");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "4")
        .await
        .expect("budget");
    let manager = crate::transcode::TranscodeManager::new(
        store,
        dir.path().into(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let admissions = manager.admissions();
    let scan = manager
        .admit_dv_title(false)
        .await
        .expect("idle maintenance");
    assert_eq!(manager.test_software_threads_in_use(), 1);
    let waiting = admissions.wait_for_slot();
    assert!(!manager.fragment_worker_idle(&scan), "a waiting viewer");
    assert!(manager.park_fragment(&scan));
    assert!(scan.is_parked());
    assert!(!scan.is_probe_only(), "a parked scan is not a probe");
    assert_eq!(scan.claimed(), (0, 0));
    assert_eq!(manager.test_software_threads_in_use(), 0);
    assert_eq!(
        manager.background_heavy_gate().available_permits(),
        0,
        "the parked scan keeps the heavy lane"
    );
    assert!(!manager.background_park_refused());
    drop(waiting);
    let viewer = admissions
        .try_admit_software(4, 4, Priority::Live)
        .expect("the viewer gets the whole pool");
    assert!(!manager.fragment_worker_idle(&scan), "still busy");
    assert!(!manager.try_unpark_fragment(&scan).await, "never beside it");
    drop(viewer);
    assert!(
        manager.admit_dv_title(false).await.is_none(),
        "the parked scan resumes before any new source work"
    );
    assert!(manager.fragment_worker_idle(&scan));
    assert!(manager.try_unpark_fragment(&scan).await);
    assert!(!scan.is_parked());
    assert_eq!(scan.claimed(), (0, 1));
    assert_eq!(manager.test_software_threads_in_use(), 1);
    {
        let cancel = tokio_util::sync::CancellationToken::new();
        let speech = manager.admit_progressive_speech(&cancel);
        tokio::pin!(speech);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), &mut speech)
                .await
                .is_err(),
            "a viewer's caption speech waits for the scan's heavy lane"
        );
        assert!(
            manager.background_park_refused(),
            "so the scan cancels rather than parking in its way"
        );
    }
    assert!(!manager.background_park_refused(), "the waiter left");
    #[cfg(target_os = "linux")]
    {
        let qualification = manager.admit_dv_title(true);
        tokio::pin!(qualification);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), &mut qualification)
                .await
                .is_err(),
            "the qualification waits for the scan's heavy lane"
        );
        assert!(
            manager.background_park_refused(),
            "so the scan cancels rather than parking in its way"
        );
    }
    drop(scan);
    // A parked admission that is dropped (a cancel) frees the node as well.
    let scan = manager.admit_dv_title(false).await.expect("admitted again");
    assert!(manager.park_fragment(&scan));
    drop(scan);
    assert!(manager.admit_dv_title(false).await.is_some());
}

/// A viewer parks a running scan instead of killing it: the same child
/// stays stopped for longer than its whole active budget and still
/// finishes, because a capacity hold is not active execution.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_viewer_parks_a_running_title_scan_and_the_same_child_finishes() {
    use crate::admission::Priority;
    use plurx_core::process::bounded;
    use plurx_core::transcode::{EncoderCaps, Pipeline};
    use std::time::Duration;
    let (store, _job, active) = crate::background_jobs::tests::active().await;
    store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "4")
        .await
        .expect("budget");
    let fence = active.fence();
    let dir = crate::test_tempdir().expect("scratch");
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&store),
        dir.path().into(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let admissions = manager.admissions();
    let admission = Arc::new(
        manager
            .admit_dv_title(false)
            .await
            .expect("idle maintenance"),
    );
    let cancel = CancellationToken::new();
    let shutdown = CancellationToken::new();
    let scan = super::super::run_source_admitted_parkable(
        &manager,
        &admission,
        &cancel,
        &shutdown,
        None,
        &fence,
        || async { true },
        bounded::output(
            "/bin/sh",
            &["-c", "sleep 1; echo scanned"],
            // Unproved stop time is active by design: the owner's 250 ms
            // wake, two stop observations and the slot RPCs each way. Leave
            // room for them on a loaded test host.
            Duration::from_secs(5),
            1024,
            plurx_core::process::ChildWork::background("parked title scan"),
        ),
    );
    let viewer = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let waiting = admissions.wait_for_slot();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !admission.is_parked() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the scan parks for the waiting viewer");
        drop(waiting);
        let playing = admissions
            .try_admit_software(4, 4, Priority::Live)
            .expect("the viewer starts while the scan is parked");
        // Longer than the child's whole 5 s active budget.
        tokio::time::sleep(Duration::from_millis(6000)).await;
        assert!(admission.is_parked(), "parked while the viewer plays");
        drop(playing);
    };
    let (output, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(scan, viewer)
    })
    .await
    .expect("the scan finishes");
    let output = output.expect("the same child finished, neither killed nor timed out");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "scanned");
    assert!(!cancel.is_cancelled());
    assert!(!admission.is_parked());
    active.finish().await;
}

/// A stopped scan that is refused its reader for longer than its child's whole
/// active budget still finishes: waiting for a reader is not active execution.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_scan_refused_its_reader_for_longer_than_its_budget_still_finishes() {
    use plurx_core::process::bounded;
    use plurx_core::store::background_jobs::JobPayload;
    use plurx_core::store::background_jobs_resources::{
        ForegroundSourceOwner, ForegroundSourcePolicy,
    };
    use plurx_core::transcode::{EncoderCaps, Pipeline};
    use std::time::Duration;
    let (store, job, active) = crate::background_jobs::tests::active().await;
    // The viewer watches the job's own file, so both need the same reader.
    let job = store
        .background_job(&job)
        .await
        .expect("read job")
        .expect("job");
    let JobPayload::FragmentIndexBuild {
        file_id,
        source_size,
        source_mtime,
        ..
    } = serde_json::from_value(job.payload).expect("typed payload")
    else {
        panic!("the fixture is an index build");
    };
    let fence = active.fence();
    let budget = fence.source_budget();
    let dir = crate::test_tempdir().expect("scratch");
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&store),
        dir.path().into(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let admission = Arc::new(manager.admit_fragment(1).await.expect("admission"));
    let cancel = CancellationToken::new();
    let shutdown = CancellationToken::new();
    let controller = std::sync::OnceLock::new();
    let scan = super::super::run_source_admitted_probe(
        &manager,
        &admission,
        &cancel,
        &shutdown,
        None,
        &fence,
        || async { true },
        async {
            let control = bounded::source_pause_controller().expect("pause controller");
            assert!(controller.set(control.clone()).is_ok(), "one scan");
            let output = bounded::output(
                "/bin/sh",
                // Still running when the viewer arrives, on a slow host too.
                &["-c", "sleep 3; echo scanned"],
                Duration::from_secs(5),
                1024,
                plurx_core::process::ChildWork::background("refused title scan"),
            )
            .await?;
            Ok::<_, std::io::Error>((output, control.paused_duration()))
        },
    );
    let viewer = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let now = crate::clock::clock_ms();
        let watching = store
            .register_foreground_source(
                ForegroundSourceOwner {
                    owner_id: uuid::Uuid::new_v4().to_string(),
                    lifetime_id: "refused-reader".into(),
                    session_incarnation: uuid::Uuid::new_v4().to_string(),
                    producer_attempt: "producer-1".into(),
                    node_id: "node-a".into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    file_id,
                    source_size,
                    source_mtime,
                    source_generation: "refused-reader".into(),
                    policy: ForegroundSourcePolicy::Rolling,
                },
                now,
                now + 20_000,
            )
            .await
            .expect("register")
            .expect("the viewer reads");
        tokio::time::timeout(Duration::from_secs(3), async {
            while budget.test_pause_acks().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the scan stops for the viewer");
        let control = controller.get().expect("the scan started");
        // Longer than the child's whole 5 s active budget, however much of
        // the wait a slow host spends asking.
        tokio::time::timeout(Duration::from_secs(15), async {
            while control.paused_duration() < Duration::from_millis(5500) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the refused wait is credited");
        assert!(store
            .release_foreground_source(watching, crate::clock::clock_ms())
            .await
            .expect("the viewer leaves"));
    };
    let (output, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(scan, viewer)
    })
    .await
    .expect("the scan finishes");
    let (output, credited) = output.expect("the same child finished, neither killed nor timed out");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "scanned");
    assert!(
        credited >= Duration::from_secs(5),
        "the refused wait was not credited: {credited:?}"
    );
    active.finish().await;
}
