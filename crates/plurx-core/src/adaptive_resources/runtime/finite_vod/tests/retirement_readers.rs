//! Real Software retirement with counted response owners. A delay retains the
//! original operation and supplies no replacement close or refund proof.
use super::copy_vod::container_restart_tests::{backdate, record, Recorded};
use super::*;
use crate::adaptive_resources::runtime::finite_vod::{
    cleanup_tests::{
        original_indexed_native_request, original_software_fixture_selected,
        original_software_fixture_with_producer,
    },
    FiniteCloseIdentity, FiniteCloseWorkspace, FiniteFile, FiniteOutput, FiniteReader,
    FiniteResponseBuffer, FiniteVodError, FiniteWriterOutcome, SoftwareAvcPumpPlan,
    SoftwareVodEvent, SoftwareVodOwner,
};
use crate::adaptive_resources::ResourceVector;
use crate::fmp4::{CutPolicy, FiniteSegmenterLimits, FragmentReaderBounds, MergeMemoryLimits};
use crate::segplan::{PlanCut, PlanEntry, PlanEntryKind, SegmentPlan, SEGPLAN_VERSION};
use crate::vod_generation::GenerationMemoryLimits;
use native_result_fixture::{Gate, Kind};
use std::time::{Duration, Instant};
use v2::scratch::ScratchLifecycleV1;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(90)
}

pub(super) fn complete_output_plan() -> SoftwareAvcPumpPlan {
    let grid = crate::transcode::VodFrameGrid::new(24, 1).expect("canonical software grid");
    let plan = SegmentPlan {
        version: SEGPLAN_VERSION,
        timescale: grid.numerator,
        entries: vec![PlanEntry {
            index: 0,
            kind: PlanEntryKind::Video,
            start_ticks: 0,
            duration_ticks: u64::from(grid.numerator),
            est_bytes: 1_000_000,
            cut: PlanCut::EndOfStream,
            fragments: 1,
        }],
        target_duration: 1,
    };
    let memory = GenerationMemoryLimits {
        reader: FragmentReaderBounds {
            buffer_bytes: 1024 * 1024,
            unit_bytes: 1024 * 1024,
            max_tracks: 8,
            max_runs: 64,
            max_samples: 4096,
        },
        read_chunk_bytes: 4096,
        retained_fragment_memory_bytes: 1024 * 1024,
        retained_fragments: 1,
        init_memory_bytes: 1024 * 1024,
        segmenter: FiniteSegmenterLimits {
            merge: MergeMemoryLimits {
                workspace_bytes: 1024 * 1024,
                output_bytes: 1024 * 1024,
                max_tracks: 8,
                max_samples: 4096,
            },
            prefix_memory_bytes: 1024 * 1024,
            split_memory_bytes: 1024 * 1024,
            published_batch_bytes: 1024 * 1024,
            retained_fragments: 1,
        },
    };
    SoftwareAvcPumpPlan::new(
        plan,
        0,
        grid,
        CutPolicy::new(1, 1, 1024 * 1024, 2, grid.numerator),
        memory,
        4096,
        1024,
        "retirement-reader-test".into(),
    )
    .expect("explicit bounded complete-output profile before admission")
}

struct FixtureRoot(tempfile::TempDir);

impl std::ops::Deref for FixtureRoot {
    type Target = tempfile::TempDir;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for FixtureRoot {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.disable_cleanup(true);
            eprintln!(
                "retained failed retirement-reader fixture: {}",
                self.0.path().display()
            );
        }
    }
}

struct OriginalOutput {
    runtime: Arc<NodeResourceRuntime>,
    owner: SoftwareVodOwner,
    preparation: OwnedPreparation,
    member: Uuid,
    output: FiniteOutput,
    init_len: u64,
    original_close_identity: FiniteCloseIdentity,
    original_reservation: u64,
    // Drop the installation after its original native selectors.
    root: FixtureRoot,
}

#[derive(Clone, Copy)]
enum EarlyReader {
    Unarmed,
    Opened,
}

fn native_children(root: &std::path::Path) -> usize {
    std::fs::read_dir(root)
        .expect("original delegated root")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("plurx-"))
        .count()
}

#[cfg(target_arch = "x86_64")]
#[tokio::test]
#[ignore = "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg"]
async fn bounded_native_indexed_avc_publishes_and_refunds_same_output_role() {
    let delegated = std::path::PathBuf::from(
        std::env::var_os("PLURX_TEST_FINITE_NATIVE_ROOT").expect("explicit isolated finite root"),
    );
    assert_eq!(native_children(&delegated), 0);
    let parent =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/finite-vod-fixtures");
    std::fs::create_dir_all(&parent).unwrap();
    let root = FixtureRoot(tempfile::tempdir_in(parent.canonicalize().unwrap()).unwrap());
    let (runtime, retained) = produce_native_indexed_s(root.path(), &delegated).await;
    let mut ticket = retained
        .prepare_eviction(deadline())
        .await
        .expect("same indexed output eviction");
    drop(retained);
    ticket
        .finish_retirement(deadline())
        .await
        .expect("same indexed role refunds");
    let accounting = runtime.accounting().unwrap();
    let support = accounting
        .native_factory_support
        .expect("standing support remains charged");
    assert_eq!(accounting.used.peak_memory_bytes, support.requested_bytes);
    assert_eq!(accounting.used.handles, support.handles);
    assert_eq!(accounting.held, 0);
    assert_eq!(native_children(&delegated), 0);
}

#[cfg(target_arch = "x86_64")]
#[tokio::test]
#[ignore = "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg"]
async fn indexed_original_r_collector_closes_after_alias_and_gate_release() {
    use crate::adaptive_resources::runtime::ordinary_finite_collector::{
        BuildGateDirectory, CoreServicePort, OrdinaryFinalizerLifecycle,
    };
    use crate::{adaptive_resources::AdmissionRefusal, process::observation::Metric};
    use tokio::sync::Notify;

    #[derive(Default)]
    struct Progress {
        ticket: Notify,
        application_released: Notify,
        completed: Notify,
        release_work: Notify,
    }

    async fn service(port: CoreServicePort, progress: Arc<Progress>) {
        let Some(work) = port.wait_work().await else {
            return;
        };
        port.prepare_original_ticket(&work, deadline())
            .await
            .unwrap();
        progress.ticket.notify_one();
        port.wait_application_release(&work, deadline())
            .await
            .unwrap();
        progress.application_released.notify_one();
        let _guard = port.gate(&work).unwrap().lock_owned().await;
        port.finish_retirement(&work, deadline()).await.unwrap();
        port.complete(&work).unwrap();
        progress.completed.notify_one();
        tokio::time::timeout_at(deadline().into(), progress.release_work.notified())
            .await
            .unwrap();
        drop(work);
        assert!(
            port.wait_work().await.is_none(),
            "one original close per slot"
        );
    }

    let delegated = std::path::PathBuf::from(
        std::env::var_os("PLURX_TEST_FINITE_NATIVE_ROOT").expect("explicit isolated finite root"),
    );
    let parent =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/finite-vod-fixtures");
    std::fs::create_dir_all(&parent).unwrap();
    let root = FixtureRoot(tempfile::tempdir_in(parent.canonicalize().unwrap()).unwrap());
    let (runtime, mut request) = original_indexed_native_request(root.path(), &delegated);
    let empty = runtime.accounting().unwrap().used;
    let key = request.rendition_id.clone();
    let directory = BuildGateDirectory::default();
    let progress = Arc::new(Progress::default());
    let mut lifecycle = OrdinaryFinalizerLifecycle::new(directory.clone());
    let client = lifecycle
        .start(&runtime, Arc::clone(&progress), service, deadline())
        .await
        .expect("original real collector support");
    let baseline = runtime.accounting().unwrap();
    assert_eq!(baseline.held, 0);
    let Metric::Known(resources) = request.demand.resources else {
        panic!("known indexed fixture demand");
    };
    runtime
        .update_capacity(
            baseline.limit_epoch.checked_add(1).unwrap(),
            Metric::Known(baseline.used.checked_add(resources).unwrap()),
        )
        .expect("owned fixture cap includes original support and R");
    request.demand.limit_epoch = runtime.accounting().unwrap().limit_epoch;

    let unbound_root = root.path().join("unbound-case");
    std::fs::create_dir(&unbound_root).unwrap();
    let (unused_runtime, wrong_request) =
        original_indexed_native_request(&unbound_root, &delegated);
    let wrong = client.reserve("wrong-rendition").unwrap();
    let refusal = runtime
        .prepare_collected_software_vod(wrong_request, &wrong, deadline())
        .err()
        .expect("mismatched collector key");
    assert!(refusal.definitely_before_reservation());
    assert_eq!(
        refusal.admission_refusal(),
        Some(AdmissionRefusal::InvalidBundle)
    );
    wrong.cancel_unbound().expect("no grant attempted");
    drop(wrong);
    Arc::try_unwrap(unused_runtime)
        .ok()
        .unwrap()
        .drain()
        .unwrap();

    assert_eq!(runtime.accounting().unwrap().used, baseline.used);
    assert_eq!(runtime.accounting().unwrap().held, 0);

    let gate = directory.gate(&key).unwrap();
    let gate_guard = gate.lock_owned().await;
    let slot = client.reserve(&key).unwrap();
    let owner = runtime
        .prepare_collected_software_vod(request, &slot, deadline())
        .expect("same directory key synchronously owns one original R");
    let charged = runtime.accounting().unwrap();
    assert_eq!(charged.held, 1);
    assert_eq!(charged.used, baseline.used.checked_add(resources).unwrap());
    assert!(
        slot.grant(&runtime).is_err(),
        "original grant latch rejects reuse"
    );
    let alias = owner.output();
    drop((owner, slot));
    tokio::time::timeout_at(deadline().into(), progress.ticket.notified())
        .await
        .unwrap();
    assert!(
        client.reserve(&key).is_err(),
        "original work still owns the key"
    );
    assert_eq!(runtime.accounting().unwrap().used, charged.used);
    assert!(
        tokio::time::timeout(
            Duration::from_millis(50),
            progress.application_released.notified(),
        )
        .await
        .is_err(),
        "the retained output alias blocks application release"
    );
    drop(alias);
    tokio::time::timeout_at(deadline().into(), progress.application_released.notified())
        .await
        .unwrap();
    assert_eq!(runtime.accounting().unwrap().used, charged.used);
    assert_eq!(runtime.accounting().unwrap().held, 1);
    assert!(
        client.reserve(&key).is_err(),
        "original gate has not released"
    );

    drop(gate_guard);
    tokio::time::timeout_at(deadline().into(), progress.completed.notified())
        .await
        .unwrap();
    assert_eq!(runtime.accounting().unwrap().used, baseline.used);
    assert_eq!(runtime.accounting().unwrap().held, 0);
    assert!(client.reserve(&key).is_err(), "completion still holds work");
    progress.release_work.notify_one();
    let next = tokio::time::timeout_at(deadline().into(), async {
        loop {
            match client.reserve(&key) {
                Ok(slot) => break slot,
                Err(AdmissionRefusal::LedgerFull) => tokio::task::yield_now().await,
                Err(error) => panic!("collector unexpectedly unavailable: {error:?}"),
            }
        }
    })
    .await
    .unwrap();
    next.cancel_unbound().unwrap();
    drop((next, client));
    lifecycle.shutdown(deadline()).await.unwrap();
    drop(lifecycle);
    assert_eq!(runtime.accounting().unwrap().used, empty);
    assert!(runtime
        .accounting()
        .unwrap()
        .native_factory_support
        .is_none());
    assert_eq!(native_children(&delegated), 0);
    Arc::try_unwrap(runtime).ok().unwrap().drain().unwrap();
}

#[cfg(target_arch = "x86_64")]
async fn produce_native_indexed_s(
    root: &std::path::Path,
    delegated: &std::path::Path,
) -> (Arc<NodeResourceRuntime>, FiniteOutput) {
    use sha2::{Digest, Sha256};
    use v2::scratch::indexed_recovery::{indexed_output_commitment, IndexedFileDigest};

    let (runtime, request) = original_indexed_native_request(root, delegated);
    let binding = request
        .command
        .indexed_binding()
        .expect("approved command binding");
    let mut owner = runtime
        .prepare_software_vod(request, deadline())
        .expect("original indexed R");
    owner
        .prepare(deadline())
        .await
        .expect("original source and native factory");
    let mut events = owner.take_events().unwrap();
    owner
        .start(deadline())
        .await
        .expect("actual contained indexed copy");
    assert_eq!(native_children(delegated), 1);
    let output = owner.output();
    assert!(!output.has_encoded_process_metadata());
    let initialized = tokio::time::timeout_at(deadline().into(), events.recv())
        .await
        .unwrap();
    let Some(SoftwareVodEvent::Initialized(identity)) = initialized else {
        panic!("expected a verified indexed init");
    };
    assert!(identity.promotion.indexed_hdr10_metadata);
    assert_eq!(identity.promotion.requested_heap_bytes(), Some(0));
    assert_eq!(identity.muxer_init, identity.served_init);
    let materialized = tokio::time::timeout_at(deadline().into(), events.recv())
        .await
        .unwrap();
    let Some(SoftwareVodEvent::Materialized {
        entry: 0,
        bytes,
        digest,
    }) = materialized
    else {
        panic!("expected materialized entry zero");
    };
    let init = read_indexed_fixture_file(&output, FiniteFile::Init).await;
    assert_eq!(
        hex::encode(Sha256::digest(init.as_ref())),
        identity.served_init
    );
    let init_digest = IndexedFileDigest::from_bytes(init.as_ref());
    let segment = read_indexed_fixture_file(&output, FiniteFile::Segment(0)).await;
    assert_eq!(segment.len() as u64, bytes);
    assert_eq!(<[u8; 32]>::from(Sha256::digest(segment.as_ref())), digest);
    let mut reader = crate::fmp4::FragmentReader::new();
    reader.push(init.as_ref());
    reader.push(segment.as_ref());
    drop(init);
    let Some(crate::fmp4::Unit::Init(init)) = reader.next_unit().unwrap() else {
        panic!("expected actual native AVC init");
    };
    assert_eq!(
        init.video().unwrap().codec,
        Some(crate::fmp4::VideoCodec::H264)
    );
    assert!(matches!(
        reader.next_unit().unwrap(),
        Some(crate::fmp4::Unit::Fragment(_))
    ));
    let segment_digest = IndexedFileDigest {
        len: bytes,
        sha256: digest,
    };
    drop(segment);
    let metadata = read_indexed_fixture_file(&output, FiniteFile::IdentityMetadata).await;
    let expected = indexed_output_commitment(
        binding,
        init_digest,
        IndexedFileDigest::from_bytes(metadata.as_ref()),
        segment_digest,
    );
    drop(metadata);

    let completion = owner
        .join_producer()
        .await
        .expect("same indexed writer/root join");
    assert_eq!(completion.parent_sources_closed, 2);
    assert!(completion
        .root_status
        .expect("actual indexed producer status")
        .success());
    let writer = completion.writer.expect("actual indexed writer result");
    assert_eq!(writer.outcome, FiniteWriterOutcome::Ran);
    assert!(writer.completed_output);
    assert_eq!(writer.indexed_output, Some(expected));
    assert_eq!(native_children(delegated), 0);
    assert_eq!(runtime.accounting().unwrap().used.processes, 1);

    let retained = owner
        .retire_output(deadline())
        .await
        .expect("same indexed output holds S");
    assert_eq!(runtime.accounting().unwrap().used.processes, 0);
    {
        let database = rusqlite::Connection::open_with_flags(
            root.join("resource-custody").join("obligations.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("read only the committed fixture journal");
        let json: String = database
            .query_row(
                "SELECT custody_json FROM retained_asset_owners WHERE rendition_id=?1",
                ["original-finite"],
                |row| row.get(0),
            )
            .expect("committed original R to S row");
        let v2::RetainedAssetsDocument::V2(custody) = v2::decode_retained_assets(&json).unwrap()
        else {
            panic!("expected the finite V3 scratch custody row");
        };
        assert_eq!(
            custody.indexed_output_commitment(),
            Some((binding, expected))
        );
    }
    (runtime, retained)
}

#[cfg(target_arch = "x86_64")]
#[tokio::test]
#[ignore = "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg"]
async fn bounded_native_indexed_s_startup_disposes_without_serving() {
    use crate::adaptive_resources::runtime::finite_vod::RetainedExitOriginal;
    use crate::adaptive_resources::runtime::operations::finite_retained_exit::RetainedExitRecord;
    use crate::resource_custody::InstallationContext;

    const PREVIOUS_OWNER_DIR: &str = "PLURX_TEST_INDEXED_DISPOSAL_PREVIOUS_OWNER_DIR";
    let delegated = std::path::PathBuf::from(
        std::env::var_os("PLURX_TEST_FINITE_NATIVE_ROOT").expect("explicit isolated finite root"),
    );
    if let Some(root) = std::env::var_os(PREVIOUS_OWNER_DIR) {
        let (runtime, output) =
            produce_native_indexed_s(std::path::Path::new(&root), &delegated).await;
        drop(output);
        let selection = select_retained_s_for_exit(&runtime);
        assert!(matches!(
            &selection.original,
            RetainedExitOriginal::Book { .. }
        ));
        runtime
            .finish_retained_shutdown(&mut RetainedExitRecord::new(selection), deadline())
            .await
            .expect("previous owner parks the original S through checked closure");
        return;
    }

    let parent =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/finite-vod-fixtures");
    std::fs::create_dir_all(&parent).unwrap();
    let root = FixtureRoot(tempfile::tempdir_in(parent.canonicalize().unwrap()).unwrap());
    let test = format!(
        "{}::bounded_native_indexed_s_startup_disposes_without_serving",
        module_path!().split_once("::").unwrap().1,
    );
    let child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", &test])
        .env(PREVIOUS_OWNER_DIR, root.path())
        .output()
        .await
        .expect("actual previous daemon process");
    assert!(
        child.status.success(),
        "previous owner failed:\n{}\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr),
    );

    let native_child = root.path().join("renditions/original-finite.ix1");
    let legacy_child = root.path().join("renditions/original-finite");
    let read_retained_row =
        || {
            let database = rusqlite::Connection::open_with_flags(
                root.path().join("resource-custody/obligations.sqlite3"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let record = database.query_row(
            "SELECT s.custody_json, o.sequence, m.identity_json FROM retained_asset_owners s
             JOIN obligations o ON o.obligation_id=s.obligation_id
             JOIN members m ON m.obligation_id=s.obligation_id WHERE s.rendition_id=?1",
            ["original-finite"],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?)),
        ).unwrap();
            let holders: i64 = database
                .query_row("SELECT COUNT(*) FROM recovered_s_holders", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(holders, 0);
            record
        };
    read_retained_row();
    let mut current = super::super::daemon_owner(
        "finite-cleanup-node".into(),
        "finite-cleanup-cluster".into(),
    );
    let runtime = Arc::new(
        NodeResourceRuntime::open_with_rendition_root(
            super::super::tests::options(
                root.path(),
                current.clone(),
                InstallationContext::Existing,
            ),
            root.path().join("renditions"),
        )
        .expect("normal startup imports the indexed S for cleanup"),
    );
    let imported = {
        let owners = runtime.recovered_s.lock().unwrap();
        assert_eq!(owners.len(), 1);
        Arc::clone(owners.values().next().unwrap())
    };
    assert!(imported.claim().is_cleanup_only());
    assert_eq!(runtime.recovered_adoptions.lock().unwrap().len(), 1);
    assert!(imported.directories.lock().unwrap().is_some());
    assert!(runtime.has_unreconciled_custody());
    assert!(runtime
        .protected_paths()
        .any(|path| path == native_child.as_path()));
    // The legacy copy directory of the same key is never indexed custody's.
    assert!(!runtime.protects_output_path(&legacy_child));
    assert!(!legacy_child.exists());
    let original_charge = runtime.accounting().unwrap();
    assert_eq!(original_charge.unknown_held, 1);
    assert_ne!(original_charge.used, ResourceVector::default());
    let source = imported.claim().media_sources()[0].clone();
    assert!(
        runtime
            .recovered_software_output(
                "original-finite",
                &source.media_file_id,
                &source.object_version,
                1,
            )
            .await
            .is_err(),
        "cleanup-only S is never selected for serving"
    );

    // Before adoption takes the directory pair, the original bytes still
    // verify against their durable commitment, and a same-length change
    // cannot pass it.
    let (command, producer, fresh_source) =
        crate::adaptive_resources::runtime::finite_vod::cleanup_tests::fresh_indexed_verification_profile(root.path());
    let verify = |cutoff| {
        runtime.verify_quarantined_indexed_s(
            "original-finite",
            &command,
            &producer,
            &fresh_source,
            cutoff,
        )
    };
    assert!(verify(Instant::now()).is_err());
    verify(deadline()).expect("actual indexed bytes match original durable evidence");
    {
        use std::os::unix::fs::FileExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(native_child.join(crate::fmp4::segment_name(0)))
            .unwrap();
        let offset = file.metadata().unwrap().len() - 1;
        let mut original = [0u8];
        assert_eq!(file.read_at(&mut original, offset).unwrap(), 1);
        assert_eq!(file.write_at(&[original[0] ^ 1], offset).unwrap(), 1);
        file.sync_data().unwrap();
        assert!(verify(deadline()).is_err());
        assert_eq!(file.write_at(&original, offset).unwrap(), 1);
        file.sync_data().unwrap();
    }
    verify(deadline()).expect("checked verification can retry after a byte mismatch");
    drop(imported);

    runtime
        .finish_daemon_startup()
        .await
        .expect("daemon startup adopts the indexed S for cleanup and closes it");
    let disposed = runtime.accounting().unwrap();
    assert_eq!(disposed.unknown_held, 0);
    assert_eq!(disposed.used, ResourceVector::default());
    assert!(!runtime.has_unreconciled_custody());
    assert!(!runtime.protects_output_path(&native_child));
    runtime
        .require_no_recovered_output_conflict("original-finite")
        .expect("no charged owner remains at the canonical directory");
    assert!(
        !native_child.exists(),
        "the retained close removed the output"
    );
    assert_eq!(
        runtime
            .recovered_software_output(
                "original-finite",
                &source.media_file_id,
                &source.object_version,
                1,
            )
            .await
            .unwrap()
            .map(|_| ()),
        None,
        "a refunded key builds fresh"
    );
    {
        let database = rusqlite::Connection::open_with_flags(
            root.path().join("resource-custody/obligations.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let holders: i64 = database
            .query_row("SELECT COUNT(*) FROM recovered_s_holders", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(
            holders, 1,
            "one durable cleanup adoption preceded the close"
        );
    }
    // Join the journal worker: a plain drop leaves SQLite's last close, which
    // removes the WAL files, racing the reopen.
    Arc::try_unwrap(runtime)
        .ok()
        .expect("the previous owner is gone")
        .drain()
        .expect("previous owner's journal worker joined");

    // The next daemon is a new process: reopening under the identity this one
    // already recorded must conflict.
    current.owner_id = uuid::Uuid::new_v4();
    let again = NodeResourceRuntime::open_with_rendition_root(
        super::super::tests::options(root.path(), current, InstallationContext::Existing),
        root.path().join("renditions"),
    )
    .expect("the next startup opens");
    again
        .finish_daemon_startup()
        .await
        .expect("nothing is left to reconcile");
    assert!(!again.has_unreconciled_custody());
    assert_eq!(again.accounting().unwrap().used, ResourceVector::default());
}

#[cfg(target_arch = "x86_64")]
#[tokio::test]
#[ignore = "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg"]
async fn bounded_native_indexed_s_disposes_after_a_reboot() {
    use crate::adaptive_resources::runtime::finite_vod::RetainedExitOriginal;
    use crate::adaptive_resources::runtime::operations::finite_retained_exit::RetainedExitRecord;

    const PREVIOUS_OWNER_DIR: &str = "PLURX_TEST_INDEXED_REBOOT_PREVIOUS_OWNER_DIR";
    let delegated = std::path::PathBuf::from(
        std::env::var_os("PLURX_TEST_FINITE_NATIVE_ROOT").expect("explicit isolated finite root"),
    );
    if let Some(root) = std::env::var_os(PREVIOUS_OWNER_DIR) {
        let (runtime, output) =
            produce_native_indexed_s(std::path::Path::new(&root), &delegated).await;
        drop(output);
        let selection = select_retained_s_for_exit(&runtime);
        assert!(matches!(
            &selection.original,
            RetainedExitOriginal::Book { .. }
        ));
        runtime
            .finish_retained_shutdown(&mut RetainedExitRecord::new(selection), deadline())
            .await
            .expect("previous owner parks the original S through checked closure");
        return;
    }

    let parent =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/finite-vod-fixtures");
    std::fs::create_dir_all(&parent).unwrap();
    let root = FixtureRoot(tempfile::tempdir_in(parent.canonicalize().unwrap()).unwrap());
    let test = format!(
        "{}::bounded_native_indexed_s_disposes_after_a_reboot",
        module_path!().split_once("::").unwrap().1,
    );
    let child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", &test])
        .env(PREVIOUS_OWNER_DIR, root.path())
        .output()
        .await
        .expect("actual previous daemon process");
    assert!(
        child.status.success(),
        "previous owner failed:\n{}\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr),
    );
    let native_child = root.path().join("renditions/original-finite.ix1");
    let legacy_child = root.path().join("renditions/original-finite");
    assert!(
        native_child.is_dir(),
        "the previous owner retained the output"
    );
    assert!(
        !legacy_child.exists(),
        "indexed output never uses the legacy directory"
    );

    assert_next_boot_disposes(root.path(), &native_child).await;
}

/// Starts the next daemon on a later kernel boot over `root`, where an earlier
/// owner retained `output`, encoded or indexed: startup removes that output
/// and settles its custody without ever importing it for serving.
async fn assert_next_boot_disposes(root: &std::path::Path, output: &std::path::Path) {
    use crate::resource_custody::{BootIdentity, InstallationContext};

    // The next daemon runs on a later kernel boot of the same node: the same
    // node and cluster, a different known boot id. Same-boot exit proof is
    // impossible; the reboot itself ended every process of the old boot.
    let mut current = super::super::daemon_owner(
        "finite-cleanup-node".into(),
        "finite-cleanup-cluster".into(),
    );
    // The encoded fixture's earlier owner ran in this process, whose recorded
    // identity a new daemon never repeats.
    current.owner_id = uuid::Uuid::new_v4();
    let BootIdentity::Known { value, .. } = &mut current.os_boot else {
        panic!("Linux reports its boot id");
    };
    *value = uuid::Uuid::new_v4();
    let runtime = NodeResourceRuntime::open_with_rendition_root(
        super::super::tests::options(root, current.clone(), InstallationContext::Existing),
        root.join("renditions"),
    )
    .expect("startup after a reboot opens");
    assert!(
        runtime.recovered_s.lock().unwrap().is_empty(),
        "output from an earlier boot is never imported for serving"
    );
    assert!(
        !output.exists(),
        "startup removed the earlier boot's output"
    );
    assert!(
        root.join("renditions").is_dir(),
        "the configured root stays"
    );
    let accounting = runtime.accounting().unwrap();
    assert_eq!(accounting.unknown_held, 0);
    assert_eq!(accounting.used, ResourceVector::default());
    assert!(!runtime.has_unreconciled_custody());
    assert!(!runtime.protects_output_path(output));
    runtime
        .finish_daemon_startup()
        .await
        .expect("daemon startup has nothing left to reconcile after a reboot");
    {
        let database = rusqlite::Connection::open_with_flags(
            root.join("resource-custody/obligations.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let (phase, settlement): (String, String) = database
            .query_row(
                "SELECT o.phase, o.settlement_json FROM retained_asset_owners s
                 JOIN obligations o ON o.obligation_id=s.obligation_id WHERE s.rendition_id=?1",
                ["original-finite"],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(phase, "settled");
        assert!(settlement.contains("retained_s_boot_ended_v1"));
        let holders: i64 = database
            .query_row("SELECT COUNT(*) FROM recovered_s_holders", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(holders, 0, "no same-boot adoption was needed");
    }
    // Join the journal worker: a plain drop leaves SQLite's last close, which
    // removes the WAL files, racing the reopen.
    runtime
        .drain()
        .expect("rebooted owner's journal worker joined");

    // The next daemon is a new process: reopening under the identity this one
    // already recorded must conflict.
    current.owner_id = uuid::Uuid::new_v4();
    // History validation accepts the boot-ended settlement on every reopen.
    let again = NodeResourceRuntime::open_with_rendition_root(
        super::super::tests::options(root, current, InstallationContext::Existing),
        root.join("renditions"),
    )
    .expect("the next startup validates the boot-ended settlement");
    again
        .finish_daemon_startup()
        .await
        .expect("history validation accepts the boot-ended settlement");
    assert_eq!(again.accounting().unwrap().used, ResourceVector::default());
}

/// The encoded producer needs no delegated cgroup root, so unlike its indexed
/// counterpart the ordinary Linux lane runs this.
#[tokio::test]
async fn encoded_s_disposes_after_a_reboot() {
    let root = kept_encoded_output().await;
    let output = root.path().join("renditions/original-finite");
    assert_next_boot_disposes(root.path(), &output).await;
}

/// A restarted container has a PID namespace of its own, so its daemon cannot
/// import the output. It removes it instead, or nothing on this boot would.
#[tokio::test]
async fn encoded_s_disposes_after_a_container_restart() {
    let root = kept_encoded_output().await;
    let output = root.path().join("renditions/original-finite");
    record(root.path(), Recorded::ContainerEnded);
    let foreign = output.join("foreign");
    std::fs::write(&foreign, b"x").expect("a file that is not recorded");
    let start = |held: bool| {
        let runtime = start_again(root.path(), None);
        assert!(runtime.recovered_s.lock().unwrap().is_empty());
        let accounting = runtime.accounting().unwrap();
        assert_eq!(accounting.unknown_held, usize::from(held));
        assert_eq!(accounting.used == ResourceVector::default(), !held);
        assert_eq!(runtime.has_unreconciled_custody(), held);
        assert_eq!(runtime.protects_output_path(&output), held);
        assert_eq!(output.exists(), held);
        runtime
    };
    let held = start(true);
    assert!(output.join("init.mp4").exists(), "nothing is removed");
    held.drain().expect("the held daemon's journal is closed");
    std::fs::remove_file(foreign).unwrap();
    let settled = start(false);
    settled
        .finish_daemon_startup()
        .await
        .expect("nothing is left to reconcile");
    settled
        .drain()
        .expect("the settled daemon's journal is closed");
    // The next start replays what this one wrote.
    drop(start(false));
}

/// The container can get all the numbers of the ended one again. Then the output
/// is worth more than its space: the import serves it.
#[tokio::test]
async fn encoded_s_that_can_be_served_again_survives_a_container_restart() {
    let root = kept_encoded_output().await;
    let output = root.path().join("renditions/original-finite");
    record(root.path(), Recorded::NumbersAgain);
    let runtime = start_again(root.path(), None);
    assert!(output.join("init.mp4").exists(), "nothing is removed");
    assert_eq!(runtime.recovered_s.lock().unwrap().len(), 1);
    assert!(runtime.protects_output_path(&output));
}

/// Only an encode that was running may have files that a power loss cut short.
/// Finished output was complete, so shorter files are not that output.
#[tokio::test]
async fn encoded_s_that_is_not_complete_stays_after_a_reboot() {
    let root = kept_encoded_output().await;
    let output = root.path().join("renditions/original-finite");
    let init = output.join("init.mp4");
    let length = init.metadata().unwrap().len();
    let resize = |length| {
        std::fs::OpenOptions::new()
            .write(true)
            .open(&init)
            .and_then(|file| file.set_len(length))
            .unwrap();
        backdate(&root.path().join("renditions"));
    };
    resize(length - 1);
    let boot = uuid::Uuid::new_v4();
    let held = start_again(root.path(), Some(boot));
    assert_eq!(held.accounting().unwrap().unknown_held, 1);
    assert!(held.protects_output_path(&output));
    assert_eq!(init.metadata().unwrap().len(), length - 1);
    held.drain().expect("the held daemon's journal is closed");
    resize(length);
    let settled = start_again(root.path(), Some(boot));
    assert_eq!(settled.accounting().unwrap().unknown_held, 0);
    assert!(!output.exists(), "nothing else kept it");
}

/// The next daemon on this node, on this boot or on another one. Drain the one
/// before it: a dropped runtime still closes its journal on another thread, and
/// takes the write-ahead log away while the next one opens it.
fn start_again(root: &std::path::Path, boot: Option<uuid::Uuid>) -> NodeResourceRuntime {
    use crate::resource_custody::{BootIdentity, InstallationContext};
    let mut current = super::super::daemon_owner(
        "finite-cleanup-node".into(),
        "finite-cleanup-cluster".into(),
    );
    current.owner_id = uuid::Uuid::new_v4();
    if let Some(boot) = boot {
        let BootIdentity::Known { value, .. } = &mut current.os_boot else {
            panic!("Linux reports its boot id");
        };
        *value = boot;
    }
    NodeResourceRuntime::open_with_rendition_root(
        super::super::tests::options(root, current, InstallationContext::Existing),
        root.join("renditions"),
    )
    .expect("the next daemon starts")
}

/// An earlier daemon finished an encode, kept its output and shut down.
async fn kept_encoded_output() -> FixtureRoot {
    use crate::adaptive_resources::runtime::finite_vod::RetainedExitOriginal;
    use crate::adaptive_resources::runtime::operations::finite_retained_exit::RetainedExitRecord;

    let fixture = OriginalOutput::produced().await;
    assert!(fixture.output.has_encoded_process_metadata());
    let retained = fixture
        .owner
        .retire_output(deadline())
        .await
        .expect("same encoded output holds S");
    let OriginalOutput {
        runtime,
        owner,
        preparation,
        output,
        root,
        ..
    } = fixture;
    drop((retained, output, owner, preparation));
    let selection = select_retained_s_for_exit(&runtime);
    assert!(matches!(
        &selection.original,
        RetainedExitOriginal::Book { .. }
    ));
    runtime
        .finish_retained_shutdown(&mut RetainedExitRecord::new(selection), deadline())
        .await
        .expect("previous owner parks the original S through checked closure");
    Arc::try_unwrap(runtime)
        .ok()
        .expect("the previous owner is gone")
        .drain()
        .expect("previous owner's journal worker joined");

    let encoded_child = root.path().join("renditions/original-finite");
    assert!(
        std::fs::read_dir(&encoded_child)
            .expect("the previous owner retained the output")
            .next()
            .is_some(),
        "the retained output holds published files"
    );
    root
}

fn select_retained_s_for_exit(
    runtime: &NodeResourceRuntime,
) -> crate::adaptive_resources::runtime::finite_vod::RetainedExitSelection {
    runtime.begin_finite_shutdown_exit().unwrap();
    let mut selection = None;
    runtime
        .visit_retained_shutdown(
            |_| false,
            |next| {
                assert!(selection.replace(next).is_none());
                Ok(())
            },
        )
        .unwrap();
    selection.expect("original S is discoverable by the checked shutdown visitor")
}

#[cfg(target_arch = "x86_64")]
async fn read_indexed_fixture_file(
    output: &FiniteOutput,
    file: FiniteFile,
) -> FiniteResponseBuffer {
    let len = output
        .file_len(file)
        .await
        .unwrap()
        .expect("actually published file");
    let reader = output
        .prepare_reader(file, 0, len, len, deadline())
        .await
        .unwrap();
    let mut buffer = output
        .allocate_response_buffer(len.try_into().unwrap(), deadline())
        .await
        .unwrap();
    while let Some(chunk) = reader.next_chunk(deadline()).await.unwrap() {
        buffer.try_extend_from_slice(chunk.as_ref()).unwrap();
    }
    reader.close(deadline()).await.unwrap();
    assert_eq!(buffer.len() as u64, len);
    buffer
}

#[cfg(target_arch = "x86_64")]
#[tokio::test]
#[ignore = "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg"]
async fn bounded_native_software_vod_consumes_same_paid_successor_grant() {
    use crate::adaptive_resources::runtime::finite_vod::cleanup_tests::{
        fixture_preparation, original_native_successor_requests,
    };
    use crate::{adaptive_resources::ResourceCapacity, process::observation::Metric};

    let delegated = std::path::PathBuf::from(
        std::env::var_os("PLURX_TEST_FINITE_NATIVE_ROOT").expect("explicit isolated finite root"),
    );
    assert_eq!(native_children(&delegated), 0);
    let parent =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/finite-vod-fixtures");
    std::fs::create_dir_all(&parent).unwrap();
    let root = FixtureRoot(tempfile::tempdir_in(parent.canonicalize().unwrap()).unwrap());
    let (runtime, mut first, mut next) = original_native_successor_requests(
        root.path(),
        &delegated,
        complete_output_plan(),
        complete_output_plan(),
    );
    assert_eq!(first.rendition_id, next.rendition_id);
    assert_eq!(first.sources[0].path, next.sources[0].path);
    assert_eq!(
        first.sources[0].object_version,
        next.sources[0].object_version
    );
    assert_eq!(
        first.command.executable().sha256(),
        next.command.executable().sha256()
    );
    let factory = runtime
        .prepare_native_factory(deadline(), None)
        .await
        .unwrap();
    drop(factory);
    let standing = runtime.accounting().unwrap();
    let Metric::Known(requested) = first.demand.resources else {
        panic!("fixed native request resources");
    };
    let paid = standing.used.checked_add(requested).unwrap();
    let bound = runtime
        .contained_producer_bound(first.native_plan.as_ref().unwrap())
        .expect("actual native leaf bound");
    let epoch = standing.limit_epoch + 1;
    let capacity = ResourceCapacity {
        kernel_tasks: Metric::Known(bound.tasks() + standing.used.processes),
        ..ResourceCapacity::from(Metric::Known(paid))
    };
    runtime.ledger.update_capacity(epoch, capacity).unwrap();
    first.demand.limit_epoch = epoch;
    next.demand.limit_epoch = epoch;

    let mut owner = runtime.prepare_software_vod(first, deadline()).unwrap();
    let preparation = fixture_preparation(&owner);
    let original_binding = preparation.state.lock().await.roles[0].binding;
    owner.prepare(deadline()).await.unwrap();
    let (output, _, _) =
        OriginalOutput::run_selected(&mut owner, &preparation, None, Some(&delegated)).await;
    assert_eq!(
        native_children(&delegated),
        0,
        "original native root joined"
    );
    let admitted = runtime.accounting().unwrap();
    assert_eq!(admitted.active_bounded_producers, 1);
    assert_eq!(admitted.unknown_peak_producers, 0);
    assert_eq!(admitted.used, paid);

    let demand = runtime.price_software_vod_successor(&next).unwrap();
    let mut close = owner.prepare_cancel(deadline()).await.unwrap();
    drop((output, owner, preparation));
    let grant = close
        .finish_retirement_into_successor(demand, deadline())
        .await
        .expect("original R positively closed")
        .expect("one successor grant");
    drop(close);
    let binding = grant.reservation.custody_binding();
    assert_ne!(binding, original_binding);
    let rebound = runtime.accounting().unwrap();
    assert_eq!(rebound.held, 1);
    assert_eq!(rebound.active_bounded_producers, 1);
    assert_eq!(rebound.unknown_peak_producers, 0);
    assert_eq!(rebound.unknown_task_peak_producers, 0);
    assert_eq!(rebound.used, paid);

    next.rebound = Some(grant);
    let mut owner = runtime
        .prepare_software_vod(next, deadline())
        .expect("consume the exact prior paid grant");
    let preparation = fixture_preparation(&owner);
    assert_eq!(preparation.state.lock().await.roles[0].binding, binding);
    assert_eq!(runtime.accounting().unwrap().used, paid);
    owner.prepare(deadline()).await.unwrap();
    let (output, _, _) =
        OriginalOutput::run_selected(&mut owner, &preparation, None, Some(&delegated)).await;
    assert_eq!(
        native_children(&delegated),
        0,
        "replacement native root joined"
    );
    assert!(
        output
            .file_len(FiniteFile::Segment(0))
            .await
            .unwrap()
            .unwrap()
            > 0
    );
    let mut close = owner.prepare_cancel(deadline()).await.unwrap();
    drop((output, owner, preparation));
    close.finish_retirement(deadline()).await.unwrap();
    let terminal = runtime.accounting().unwrap();
    assert_eq!(terminal.held, 0);
    assert_eq!(terminal.used, standing.used);
    assert_eq!(native_children(&delegated), 0);
    drop((close, root));
}

#[cfg(target_arch = "x86_64")]
#[tokio::test]
#[ignore = "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg"]
async fn bounded_native_software_vod_retires_original_and_reuses_capacity() {
    let delegated = std::path::PathBuf::from(
        std::env::var_os("PLURX_TEST_FINITE_NATIVE_ROOT").expect("explicit isolated finite root"),
    );
    assert_eq!(native_children(&delegated), 0);
    let (fixture, _) = OriginalOutput::produce_selected(None, Some(&delegated)).await;
    assert_eq!(
        native_children(&delegated),
        0,
        "original domain removed before positive process close"
    );
    let before = fixture.runtime.accounting().unwrap();
    // The contained producer takes its enforced ceilings only while node
    // memory and task capacity are both known; otherwise it serializes as an
    // unknown peak. Which applies depends on the host's observation.
    use crate::process::observation::Metric;
    let bounded = matches!(before.capacity.memory_bytes, Metric::Known(_))
        && matches!(before.capacity.kernel_tasks, Metric::Known(_));
    assert_eq!(before.unknown_peak_producers, usize::from(!bounded));
    assert_eq!(before.unknown_task_peak_producers, usize::from(!bounded));
    assert_eq!(before.active_bounded_producers, usize::from(bounded));
    let retained = fixture
        .owner
        .retire_output(deadline())
        .await
        .expect("conserving native R to S");
    let active = fixture.runtime.accounting().unwrap();
    assert_eq!(
        active.used.processes, 0,
        "original native root capacity reusable"
    );
    assert!(active.used.peak_memory_bytes < before.used.peak_memory_bytes);
    let mut ticket = retained
        .prepare_eviction(deadline())
        .await
        .expect("original retained output eviction");
    let OriginalOutput {
        runtime,
        owner,
        preparation,
        output,
        root,
        ..
    } = fixture;
    drop((retained, owner, preparation, output));
    ticket
        .finish_retirement(deadline())
        .await
        .expect("original native output and app owner closed");
    let after = runtime.accounting().unwrap();
    let support = after
        .native_factory_support
        .expect("original standing native support remains charged");
    assert_eq!(after.held, 0);
    assert_eq!(after.used.peak_memory_bytes, support.requested_bytes);
    assert_eq!(after.used.handles, support.handles);
    assert_eq!(after.unknown_peak_producers, 0);
    assert_eq!(after.unknown_task_peak_producers, 0);
    assert_eq!(native_children(&delegated), 0);
    drop((ticket, root));
}

#[cfg(target_arch = "x86_64")]
#[tokio::test]
#[ignore = "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg"]
async fn bounded_native_software_preclone_refusal_settles_exact_original_arm() {
    use crate::adaptive_resources::physical_graph::finite_native::REFUSE_AFTER_NATIVE_SETUP;
    let delegated = std::path::PathBuf::from(
        std::env::var_os("PLURX_TEST_FINITE_NATIVE_ROOT").expect("explicit isolated finite root"),
    );
    let parent =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/finite-vod-fixtures");
    std::fs::create_dir_all(&parent).expect("repo-local native fixture parent");
    let parent = std::fs::canonicalize(parent).expect("canonical native ancestry");
    let root = FixtureRoot(tempfile::tempdir_in(parent).expect("original finite test root"));
    let (runtime, mut owner, preparation, _) =
        original_software_fixture_selected(root.path(), complete_output_plan(), Some(&delegated));
    let result = REFUSE_AFTER_NATIVE_SETUP
        .scope((), owner.start(deadline()))
        .await;
    let error = result.expect_err("exact original native setup refuses before clone");
    assert_eq!(
        error.into_io_error().to_string(),
        "fixture refusal after original native domain setup"
    );
    let binding = preparation.state.lock().await.roles[0].binding;
    let held = runtime.accounting().unwrap();
    assert_eq!(held.unknown_held, 1);
    // As in the retirement fixture, the held producer's claim class follows
    // the host's capacity observation.
    use crate::process::observation::Metric;
    let bounded = matches!(held.capacity.memory_bytes, Metric::Known(_))
        && matches!(held.capacity.kernel_tasks, Metric::Known(_));
    assert_eq!(held.unknown_peak_producers, usize::from(!bounded));
    assert_eq!(held.used.processes, 1);
    assert_eq!(
        native_children(&delegated),
        0,
        "original native setup was reaped"
    );
    let mut ticket = owner
        .prepare_cancel(deadline())
        .await
        .expect("same durable original setup close");
    assert_eq!(
        runtime.accounting().unwrap().used,
        held.used,
        "an outstanding app owner remains charged"
    );
    drop((owner, preparation));
    ticket
        .finish_retirement(deadline())
        .await
        .expect("original native setup and app owner settled");
    let after = runtime.accounting().unwrap();
    assert_eq!(after.held, 0);
    assert_eq!(after.used.processes, 0);
    assert!(!runtime
        .ledger
        .inner
        .lock()
        .unwrap()
        .entries
        .contains_key(&binding.reservation));
    let support = after
        .native_factory_support
        .expect("standing reaper stays charged");
    assert_eq!(after.used.peak_memory_bytes, support.requested_bytes);
    assert_eq!(after.used.handles, support.handles);
    assert_eq!(native_children(&delegated), 0);
    drop((ticket, root));
}

impl OriginalOutput {
    async fn produced() -> Self {
        Self::produce(None).await.0
    }

    async fn produce(early: Option<EarlyReader>) -> (Self, Option<FiniteReader>) {
        Self::produce_selected(early, None).await
    }

    async fn produce_selected(
        early: Option<EarlyReader>,
        native_root: Option<&std::path::Path>,
    ) -> (Self, Option<FiniteReader>) {
        let parent = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/finite-vod-fixtures");
        std::fs::create_dir_all(&parent).expect("repo-local native fixture parent");
        let parent = std::fs::canonicalize(parent).expect("canonical native ancestry");
        let root = FixtureRoot(
            tempfile::Builder::new()
                .prefix("retirement-reader-")
                .tempdir_in(parent)
                .expect("actual finite installation"),
        );
        let (runtime, mut owner, preparation, member) = if native_root.is_some() {
            original_software_fixture_selected(root.path(), complete_output_plan(), native_root)
        } else {
            original_software_fixture_with_producer(root.path(), complete_output_plan())
        };
        if native_root.is_some() {
            let (prepared, other_waiter) = tokio::join!(
                owner.prepare(deadline()),
                runtime.prepare_native_factory(deadline(), None),
            );
            prepared.expect("original native support before actual source preparation");
            let left = other_waiter.expect("concurrent preparation shares the original factory");
            let right = runtime
                .prepare_native_factory(deadline(), None)
                .await
                .expect("a subsequent preparation shares the same original factory");
            assert!(std::ptr::eq(left.root().unwrap(), right.root().unwrap()));
            let support = runtime
                .accounting()
                .unwrap()
                .native_factory_support
                .unwrap();
            assert_eq!(
                support.phase,
                crate::adaptive_resources::FinalizationSupportPhase::Active
            );
        }
        let (output, init_len, early_reader) =
            Self::run_selected(&mut owner, &preparation, early, native_root).await;
        let original_close_identity = preparation.finite_identity(0);
        let original_reservation = preparation.state.lock().await.roles[0].binding.reservation;
        (
            Self {
                runtime,
                owner,
                preparation,
                member,
                output,
                init_len,
                original_close_identity,
                original_reservation,
                root,
            },
            early_reader,
        )
    }

    async fn run_selected(
        owner: &mut SoftwareVodOwner,
        preparation: &OwnedPreparation,
        early: Option<EarlyReader>,
        native_root: Option<&std::path::Path>,
    ) -> (FiniteOutput, u64, Option<FiniteReader>) {
        let mut events = owner.take_events().expect("original producer events");
        owner
            .start(deadline())
            .await
            .expect("actual software producer");
        if let Some(native_root) = native_root {
            assert_eq!(
                native_children(native_root),
                1,
                "original native domain is retained while its writer runs"
            );
        }
        let output = owner.output();
        let mut initialized = 0_u32;
        let mut materialized = 0_u32;
        let mut published_bytes = 0_u64;
        let mut early_reader = None;
        if early.is_some() {
            // Initialized follows the original Init publication and sync. Do
            // not even construct join_producer until this selection is ready:
            // its completed join fences later native opens on the original R.
            loop {
                match tokio::time::timeout_at(deadline().into(), events.recv())
                    .await
                    .expect("actual initial publication event watchdog")
                {
                    Some(SoftwareVodEvent::Initialized(_)) => {
                        initialized += 1;
                        let len = output
                            .file_len(FiniteFile::Init)
                            .await
                            .expect("original Init inventory before join")
                            .expect("Initialized names the actual published Init");
                        assert!(len > 1);
                        let cap = if matches!(early, Some(EarlyReader::Opened)) {
                            1
                        } else {
                            len
                        };
                        let reader = output
                            .prepare_reader(FiniteFile::Init, 0, len, cap, deadline())
                            .await
                            .expect("original reader selection before producer join");
                        if matches!(early, Some(EarlyReader::Opened)) {
                            let first = reader
                                .next_chunk(deadline())
                                .await
                                .expect("actual native open before producer join")
                                .expect("first original byte before the entry fence");
                            assert_eq!(first.as_ref().len(), 1);
                            drop(first);
                        }
                        {
                            let bundle = preparation.state.lock().await;
                            assert!(!bundle.roles[0].finite_vod.as_ref().unwrap().producer_joined);
                        }
                        early_reader = Some(reader);
                        break;
                    }
                    Some(SoftwareVodEvent::Materialized { entry, bytes, .. }) => {
                        assert_eq!(entry, 0, "only the admitted segment is produced");
                        materialized += 1;
                        published_bytes += bytes;
                    }
                    // Preserve the real completion diagnostics if native
                    // setup failed before it could emit Initialized.
                    None => break,
                }
            }
        }
        let completion = {
            let joined = owner.join_producer();
            tokio::pin!(joined);
            let mut open = true;
            loop {
                tokio::select! {
                    result = &mut joined => break result.expect("original root and writer joins"),
                    event = events.recv(), if open => {
                        match event {
                            Some(SoftwareVodEvent::Initialized(_)) => initialized += 1,
                            Some(SoftwareVodEvent::Materialized { entry, bytes, .. }) => {
                                assert_eq!(entry, 0, "only the admitted segment is produced");
                                materialized += 1;
                                published_bytes += bytes;
                            }
                            None => open = false,
                        }
                    }
                }
            }
        };
        while let Ok(event) = events.try_recv() {
            match event {
                SoftwareVodEvent::Initialized(_) => initialized += 1,
                SoftwareVodEvent::Materialized { entry, bytes, .. } => {
                    assert_eq!(entry, 0, "only the admitted segment is produced");
                    materialized += 1;
                    published_bytes += bytes;
                }
            }
        }
        drop(events);
        eprintln!(
            "original retirement fixture completion: {completion:?}; initialized={initialized}; materialized={materialized}; published_bytes={published_bytes}"
        );
        assert!(
            completion
                .root_status
                .expect("actual root status")
                .success(),
            "actual producer failed before retirement behavior: {completion:?}"
        );
        let writer = completion.writer.expect("actual writer completion");
        assert_eq!(writer.outcome, FiniteWriterOutcome::Ran);
        assert!(writer.completed_output);
        let init_len = output
            .file_len(FiniteFile::Init)
            .await
            .expect("original inventory")
            .expect("actual published init");
        assert!(init_len > 1);
        (output, init_len, early_reader)
    }

    async fn lifecycle(&self) -> ScratchLifecycleV1 {
        let bundle = self.preparation.state.lock().await;
        bundle.roles[0].bootstrap[&self.member]
            .fold()
            .unwrap()
            .state()
            .asset
            .lifecycle
    }

    async fn freeze(&self) {
        self.owner
            .freeze_output(deadline())
            .await
            .expect("actual producer freeze");
        assert_eq!(self.lifecycle().await, ScratchLifecycleV1::Frozen);
    }

    async fn identity(&self) -> (i64, Uuid, Uuid, u16, u32) {
        let bundle = self.preparation.state.lock().await;
        let role = &bundle.roles[0];
        assert!(!role.refunded);
        assert!(
            role.retirement.is_none(),
            "no target committed while waiting"
        );
        let handle = role.handle.as_ref().expect("same original obligation");
        let state = role.bootstrap[&self.member].fold().unwrap().state();
        (
            role.sequence,
            handle.obligation_id(),
            handle.graph_id(),
            state.asset.totals.pending_jobs,
            state.asset.totals.readers,
        )
    }

    async fn reader(&self, memory_cap: u64) -> FiniteReader {
        self.output
            .prepare_reader(FiniteFile::Init, 0, self.init_len, memory_cap, deadline())
            .await
            .expect("actual counted reader")
    }

    async fn finish(self, retained: FiniteOutput) {
        let mut ticket = retained
            .prepare_eviction(deadline())
            .await
            .expect("original retained cleanup");
        assert_eq!(ticket.original_identity(), self.original_close_identity);
        assert_ne!(
            self.preparation.state.lock().await.roles[0]
                .binding
                .reservation,
            self.original_reservation,
            "R-to-S changes the reservation, never the original close identity"
        );
        let Self {
            runtime,
            owner,
            preparation,
            output,
            root,
            ..
        } = self;
        drop((retained, output, owner, preparation));
        let original = ticket.original_identity();
        let mut workspace = FiniteCloseWorkspace::new();
        ticket
            .finish_retirement_in(&mut workspace, deadline())
            .await
            .expect("known native cleanup and final refund with fixed workspace");
        let completed = match ticket.into_completed() {
            Ok(completed) => completed,
            Err(_) => panic!("real retained close must consume its empty ticket"),
        };
        assert_eq!(completed.original_identity(), original);
        let final_state = runtime.accounting().expect("final accounting");
        assert_eq!(final_state.held, 0);
        assert_eq!(
            runtime
                .affected_owner_inventory()
                .snapshot()
                .unwrap()
                .records()
                .count(),
            0,
            "final physical/application destruction and ledger refund retire the original census row"
        );
        assert_eq!(final_state.unknown_peak_producers, 0);
        assert_eq!(final_state.used, ResourceVector::default());
        Arc::try_unwrap(runtime)
            .ok()
            .expect("all original selectors dropped")
            .drain()
            .expect("original journal worker joined");
        drop(root);
    }
}

fn assert_deadline(error: FiniteVodError) {
    assert_eq!(error.into_io_error().kind(), std::io::ErrorKind::TimedOut);
}

async fn read_init(reader: &FiniteReader, mut buffer: FiniteResponseBuffer, len: u64) {
    while (buffer.len() as u64) < len {
        let chunk = reader
            .next_chunk(deadline())
            .await
            .expect("same counted reader after retirement")
            .expect("actual init chunk");
        buffer
            .try_extend_from_slice(chunk.as_ref())
            .expect("admitted response partition");
    }
    assert_eq!(buffer.len() as u64, len);
    assert!(buffer.windows(4).any(|marker| marker == b"moov"));
    reader
        .close(deadline())
        .await
        .expect("positive native reader close");
}

#[tokio::test]
async fn finite_response_allocation_waits_for_original_frozen_retirement_without_early_credit() {
    let fixture = OriginalOutput::produced().await;
    fixture.freeze().await;
    let before = fixture.identity().await;
    let charge = fixture.runtime.accounting().unwrap().used;
    let result = fixture
        .output
        .allocate_response_buffer(
            fixture.init_len as usize,
            Instant::now() + Duration::from_millis(50),
        )
        .await;
    assert_deadline(result.err().expect("Frozen cannot grant a response slot"));
    assert_eq!(fixture.identity().await, before);
    assert_eq!(fixture.runtime.accounting().unwrap().used, charge);
    assert_eq!(
        fixture.runtime.accounting().unwrap().unknown_peak_producers,
        1
    );

    let mut allocation = Box::pin(
        fixture
            .output
            .allocate_response_buffer(fixture.init_len as usize, deadline()),
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut allocation)
            .await
            .is_err()
    );
    assert_eq!(
        fixture.identity().await,
        before,
        "waiting creates no journal operation"
    );
    let (buffer, retained) = tokio::join!(allocation, fixture.owner.retire_output(deadline()));
    let buffer = buffer.expect("original retirement wakes response allocation");
    let retained = retained.expect("same R-to-S commit");
    let reader = fixture.reader(fixture.init_len).await;
    read_init(&reader, buffer, fixture.init_len).await;
    drop(reader);
    assert_eq!(
        fixture.runtime.accounting().unwrap().unknown_peak_producers,
        0
    );
    fixture.finish(retained).await;
}

#[tokio::test]
async fn finite_reader_preparation_waits_for_original_frozen_retirement_without_new_arm() {
    let fixture = OriginalOutput::produced().await;
    let buffer = fixture
        .output
        .allocate_response_buffer(fixture.init_len as usize, deadline())
        .await
        .expect("original response partition before freeze");
    assert_eq!(fixture.lifecycle().await, ScratchLifecycleV1::Open);
    let joined_identity = fixture.identity().await;
    let joined_charge = fixture.runtime.accounting().unwrap().used;
    let result = fixture
        .output
        .prepare_reader(
            FiniteFile::Init,
            0,
            fixture.init_len,
            fixture.init_len,
            Instant::now() + Duration::from_millis(50),
        )
        .await;
    assert_deadline(
        result
            .err()
            .expect("joined R cannot enter a new native reader"),
    );
    assert_eq!(
        fixture.identity().await,
        joined_identity,
        "post-join selection waits without creating a lease or Arm"
    );
    assert_eq!(fixture.runtime.accounting().unwrap().used, joined_charge);
    assert_eq!(
        fixture.runtime.accounting().unwrap().unknown_peak_producers,
        1
    );
    fixture.freeze().await;
    let before = fixture.identity().await;
    let charge = fixture.runtime.accounting().unwrap().used;
    let result = fixture
        .output
        .prepare_reader(
            FiniteFile::Init,
            0,
            fixture.init_len,
            fixture.init_len,
            Instant::now() + Duration::from_millis(50),
        )
        .await;
    assert_deadline(result.err().expect("Frozen cannot arm a new reader"));
    assert_eq!(
        fixture.identity().await,
        before,
        "expired selection creates no lease/Arm"
    );
    assert_eq!(fixture.runtime.accounting().unwrap().used, charge);

    let mut selection = Box::pin(fixture.output.prepare_reader(
        FiniteFile::Init,
        0,
        fixture.init_len,
        fixture.init_len,
        deadline(),
    ));
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut selection)
            .await
            .is_err()
    );
    assert_eq!(fixture.identity().await, before);
    let (reader, retained) = tokio::join!(selection, fixture.owner.retire_output(deadline()));
    let reader = reader.expect("original retirement wakes new reader selection");
    let retained = retained.expect("same R-to-S commit");
    read_init(&reader, buffer, fixture.init_len).await;
    drop(reader);
    fixture.finish(retained).await;
}

#[tokio::test]
async fn finite_retirement_waits_for_same_frozen_reader_io_and_transfers_its_lease() {
    let (fixture, reader) = OriginalOutput::produce(Some(EarlyReader::Opened)).await;
    let reader = reader.expect("same reader opened and read before producer join");
    fixture.freeze().await;
    let lease = reader.fixture_lease_id();
    let gate = Gate::install_next(Kind::ReaderRead, lease);
    let mut read = Box::pin(reader.next_chunk(deadline()));
    tokio::select! {
        result = &mut read => panic!("original read returned before held native result: {}", result.is_ok()),
        result = tokio::time::timeout(Duration::from_secs(10), gate.reached()) => {
            result.expect("same actual pread reached native-result gate");
        }
    }
    drop(read); // The same live reader retains its original armed native job.
    let native = gate.identity();
    let charge = fixture.runtime.accounting().unwrap().used;
    let result = fixture
        .owner
        .retire_output(Instant::now() + Duration::from_millis(50))
        .await;
    assert_deadline(
        result
            .err()
            .expect("retirement waits for original reader Observe"),
    );
    let before = fixture.identity().await;
    assert_eq!(before.3, 1, "same read holds the sole asset IO slot");
    assert_eq!(before.4, 1, "same original reader lease remains charged");
    assert_eq!(gate.identity(), native);
    assert_eq!(fixture.runtime.accounting().unwrap().used, charge);
    assert_eq!(
        fixture.runtime.accounting().unwrap().unknown_peak_producers,
        1
    );

    let mut retirement = Box::pin(fixture.owner.retire_output(deadline()));
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut retirement)
            .await
            .is_err()
    );
    assert_eq!(fixture.identity().await, before);
    assert_eq!(gate.identity(), native);
    drop(gate);
    let (chunk, retained) = tokio::join!(reader.next_chunk(deadline()), retirement);
    let chunk = chunk
        .expect("same read observed after native result release")
        .expect("actual next byte");
    assert_eq!(chunk.as_ref().len(), 1);
    drop(chunk);
    let retained = retained.expect("same retirement resumes after original reader Observe");
    assert_eq!(reader.fixture_lease_id(), lease);
    reader
        .close(deadline())
        .await
        .expect("same transferred reader closes positively");
    drop(reader);
    assert_eq!(
        fixture.runtime.accounting().unwrap().unknown_peak_producers,
        0
    );
    fixture.finish(retained).await;
}

#[tokio::test]
async fn finite_reader_selected_before_join_opens_on_the_same_charged_output() {
    let (fixture, reader) = OriginalOutput::produce(Some(EarlyReader::Unarmed)).await;
    let reader = reader.expect("reader selected before producer join");
    assert_eq!(fixture.lifecycle().await, ScratchLifecycleV1::Open);
    let before = fixture.runtime.accounting().unwrap();
    assert_eq!(before.unknown_peak_producers, 1);
    let buffer = fixture
        .output
        .allocate_response_buffer(fixture.init_len as usize, deadline())
        .await
        .expect("original response partition before freeze");

    read_init(&reader, buffer, fixture.init_len).await;
    drop(reader);
    let after = fixture.runtime.accounting().unwrap();
    assert_eq!(after.used, before.used);
    assert_eq!(after.unknown_peak_producers, 1);

    let retained = fixture.owner.retire_output(deadline()).await.unwrap();
    fixture.finish(retained).await;
}

#[tokio::test]
async fn finite_freeze_waits_for_prepared_unarmed_reader_and_drop_settles_original_selection() {
    let (fixture, reader) = OriginalOutput::produce(Some(EarlyReader::Unarmed)).await;
    let reader = reader.expect("same reader selected before producer join");
    let before = fixture.identity().await;
    let charge = fixture.runtime.accounting().unwrap().used;
    let result = fixture
        .owner
        .freeze_output(Instant::now() + Duration::from_millis(50))
        .await;
    assert_deadline(result.expect_err("unarmed selected reader blocks Fence"));
    assert_eq!(fixture.lifecycle().await, ScratchLifecycleV1::Open);
    assert_eq!(
        fixture.identity().await,
        before,
        "no Freeze or reader Arm while caller is live"
    );
    assert_eq!(fixture.runtime.accounting().unwrap().used, charge);
    assert_eq!(
        fixture.runtime.accounting().unwrap().unknown_peak_producers,
        1
    );

    let mut freeze = Box::pin(fixture.owner.freeze_output(deadline()));
    assert!(tokio::time::timeout(Duration::from_millis(50), &mut freeze)
        .await
        .is_err());
    assert_eq!(fixture.identity().await, before);
    drop(reader); // Only the original unarmed selection requests closure.
    freeze
        .await
        .expect("same selection is settled while Open before Fence");
    assert_eq!(fixture.lifecycle().await, ScratchLifecycleV1::Frozen);
    let after = fixture.identity().await;
    assert_eq!(after.1, before.1, "same original obligation");
    assert_eq!(after.2, before.2, "same original graph");
    assert_eq!(after.3, 0, "no native reader IO left unresolved");
    assert_eq!(after.4, 0, "dropped unentered reader acquired no lease");
    let retained = fixture
        .owner
        .retire_output(deadline())
        .await
        .expect("same conserving retirement");
    fixture.finish(retained).await;
}

async fn assert_original_reader_ack_pending(
    fixture: &OriginalOutput,
    lease: Uuid,
    original: [Uuid; 3],
    stage: bootstrap::readers::ack_observation_fixture::Stage,
) {
    use bootstrap::readers::ack_observation_fixture::{pending_ids, Stage};
    let bundle = fixture.preparation.state.lock().await;
    let role = &bundle.roles[0];
    let command = match stage {
        Stage::Arm => original[0],
        Stage::Observe => original[1],
    };
    let transition = role
        .transition
        .as_ref()
        .expect("same queued reader transition");
    assert!(transition.effect == Effect::Bootstrap(fixture.member));
    assert_eq!(transition.operation.id, command);
    assert!(
        transition.operation.pending.is_some(),
        "original reply remains unobserved"
    );
    assert!(transition.operation.result.is_none());
    assert_eq!(
        pending_ids(role, fixture.member, lease),
        (original, command)
    );
}

async fn frozen_reader_before_ack_observed_waits_for_original_handoff(
    stage: bootstrap::readers::ack_observation_fixture::Stage,
) {
    use bootstrap::readers::ack_observation_fixture::Gate as AckObservationGate;
    let (fixture, reader) = OriginalOutput::produce(Some(EarlyReader::Opened)).await;
    let reader = reader.expect("same reader opened before producer join");
    fixture.freeze().await;
    let lease = reader.fixture_lease_id();
    let gate = AckObservationGate::install(lease, stage);
    let mut read = Box::pin(reader.next_chunk(deadline()));
    let original = tokio::select! {
        result = &mut read => panic!("reader returned before its queued {stage:?} ACK observation was paused: {}", result.is_ok()),
        result = tokio::time::timeout(Duration::from_secs(10), gate.reached()) => {
            result.expect("original command queued before ACK observed")
        }
    };
    // Only the borrowed read leaves. The real command may already have
    // committed in SQL; its exact runtime ACK remains unobserved here.
    drop(read);
    assert_original_reader_ack_pending(&fixture, lease, original, stage).await;
    let before = fixture.identity().await;
    let charge = fixture.runtime.accounting().unwrap().used;
    assert_eq!(
        fixture.runtime.accounting().unwrap().unknown_peak_producers,
        1
    );

    let expired_allocation = fixture
        .output
        .allocate_response_buffer(
            fixture.init_len as usize,
            Instant::now() + Duration::from_millis(50),
        )
        .await;
    assert_deadline(
        expired_allocation
            .err()
            .expect("queued reader ACK cannot grant a new body"),
    );
    let expired_selection = fixture
        .output
        .prepare_reader(
            FiniteFile::Init,
            0,
            fixture.init_len,
            fixture.init_len,
            Instant::now() + Duration::from_millis(50),
        )
        .await;
    assert_deadline(
        expired_selection
            .err()
            .expect("queued reader ACK cannot arm a new reader"),
    );
    assert_original_reader_ack_pending(&fixture, lease, original, stage).await;
    assert_eq!(fixture.identity().await, before);
    assert_eq!(fixture.runtime.accounting().unwrap().used, charge);

    let mut allocation = Box::pin(
        fixture
            .output
            .allocate_response_buffer(fixture.init_len as usize, deadline()),
    );
    let mut selection = Box::pin(fixture.output.prepare_reader(
        FiniteFile::Init,
        0,
        fixture.init_len,
        fixture.init_len,
        deadline(),
    ));
    let mut retirement = Box::pin(fixture.owner.retire_output(deadline()));
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut allocation)
            .await
            .is_err(),
        "response allocation waits for this original handoff, rather than refusing State"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut selection)
            .await
            .is_err(),
        "new reader waits without arming into the original reader transition"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut retirement)
            .await
            .is_err(),
        "retirement cannot consume another reader's unobserved ACK"
    );
    assert_original_reader_ack_pending(&fixture, lease, original, stage).await;
    assert_eq!(
        fixture.identity().await,
        before,
        "no replacement command or reader lease"
    );
    assert_eq!(fixture.runtime.accounting().unwrap().used, charge);
    assert_eq!(
        fixture.runtime.accounting().unwrap().unknown_peak_producers,
        1
    );

    drop(gate);
    let (chunk, retained, buffer, selected) = tokio::join!(
        reader.next_chunk(deadline()),
        retirement,
        allocation,
        selection,
    );
    let chunk = chunk
        .expect("same original read observes its retained ACK")
        .expect("original next byte");
    assert_eq!(chunk.as_ref().len(), 1);
    drop(chunk);
    assert_eq!(reader.fixture_lease_id(), lease);
    let retained = retained.expect("same original conserving R-to-S operation");
    let buffer = buffer.expect("known S wakes original allocation request");
    let selected = selected.expect("known S wakes original reader selection");
    reader
        .close(deadline())
        .await
        .expect("same transferred reader closes positively");
    drop(reader);
    read_init(&selected, buffer, fixture.init_len).await;
    drop(selected);
    assert_eq!(
        fixture.runtime.accounting().unwrap().unknown_peak_producers,
        0
    );
    fixture.finish(retained).await;
}

#[tokio::test]
async fn finite_frozen_reader_arm_before_ack_observed_waits_for_same_handoff() {
    frozen_reader_before_ack_observed_waits_for_original_handoff(
        bootstrap::readers::ack_observation_fixture::Stage::Arm,
    )
    .await;
}

#[tokio::test]
async fn finite_frozen_reader_observe_before_ack_observed_waits_for_same_handoff() {
    frozen_reader_before_ack_observed_waits_for_original_handoff(
        bootstrap::readers::ack_observation_fixture::Stage::Observe,
    )
    .await;
}

#[tokio::test]
async fn conserving_retirement_keeps_original_census_identity_through_final_close() {
    use crate::adaptive_resources::owner_inventory::{OwnerFamily, OwnerKind};
    let fixture = OriginalOutput::produced().await;
    let before = fixture
        .runtime
        .affected_owner_inventory()
        .snapshot()
        .unwrap();
    let original = before.records().next().expect("original R row");
    assert_eq!(before.records().count(), 1);
    assert_eq!(original.family, OwnerFamily::BufferedVod);
    assert_eq!(original.kind, OwnerKind::Producer);
    let identity = original.identity;
    fixture.freeze().await;
    let retained = fixture
        .owner
        .retire_output(deadline())
        .await
        .expect("actual conserving R-to-S commit");
    let after = fixture
        .runtime
        .affected_owner_inventory()
        .snapshot()
        .unwrap();
    assert_eq!(
        after.records().count(),
        1,
        "replacement never registers a second owner"
    );
    let survivor = after.records().next().unwrap();
    assert_eq!(
        survivor.identity, identity,
        "the same original identity survives the swap"
    );
    assert_eq!(survivor.family, OwnerFamily::RetainedResidency);
    assert_eq!(survivor.kind, OwnerKind::Residency);
    assert!(after.epoch() > before.epoch());
    fixture.finish(retained).await;
}

#[tokio::test]
async fn positively_closed_finite_reader_keeps_application_guard_until_selector_drop() {
    let fixture = OriginalOutput::produced().await;
    fixture.freeze().await;
    let retained = fixture
        .owner
        .retire_output(deadline())
        .await
        .expect("original S commit");
    let reader = fixture.reader(fixture.init_len).await;
    reader
        .close(deadline())
        .await
        .expect("actual native reader close");
    let mut ticket = retained
        .prepare_eviction(deadline())
        .await
        .expect("original close ticket");
    let OriginalOutput {
        runtime,
        owner,
        preparation,
        output,
        root,
        ..
    } = fixture;
    drop((retained, output, owner, preparation));
    assert!(
        ticket
            .wait_application_release(Instant::now() + Duration::from_millis(50))
            .await
            .is_err(),
        "positive native close is not destruction of the reader selector"
    );
    assert_eq!(runtime.accounting().unwrap().held, 1);
    drop(reader);
    ticket
        .wait_application_release(deadline())
        .await
        .expect("actual last selector destroyed");
    ticket
        .finish_retirement_in(&mut FiniteCloseWorkspace::new(), deadline())
        .await
        .expect("original native/application terminal");
    assert!(ticket.into_completed().is_ok());
    assert_eq!(runtime.accounting().unwrap().held, 0);
    Arc::try_unwrap(runtime)
        .ok()
        .expect("original aliases gone")
        .drain()
        .unwrap();
    drop(root);
}

async fn retained_exit_service(
    port: crate::adaptive_resources::runtime::ordinary_finite_collector::CoreServicePort,
    _: Arc<()>,
) {
    while let Some(work) = port.wait_work().await {
        assert!(port.is_retained_shutdown(&work).unwrap());
        let gate = port.gate(&work).unwrap();
        let _guard = gate.lock_owned().await;
        port.finish_retained_shutdown(&work, deadline())
            .await
            .expect("same paid retained exit");
    }
}

#[tokio::test]
async fn retained_shutdown_full_fixed_pool_refuses_then_retries_without_truncating_s() {
    use crate::adaptive_resources::runtime::ordinary_finite_collector::{
        BuildGateDirectory, OrdinaryFinalizerLifecycle, ORDINARY_COLLECTOR_SLOTS,
    };
    let fixture = OriginalOutput::produced().await;
    fixture.freeze().await;
    let retained = fixture
        .owner
        .retire_output(deadline())
        .await
        .expect("original S commit");
    let mut lifecycle = OrdinaryFinalizerLifecycle::new(BuildGateDirectory::default());
    let client = lifecycle
        .start(
            &fixture.runtime,
            Arc::new(()),
            retained_exit_service,
            deadline(),
        )
        .await
        .expect("real independently paid fixed pool");
    let mut slots = Vec::new();
    for index in 0..ORDINARY_COLLECTOR_SLOTS {
        slots.push(client.reserve(&format!("occupied-{index}")).unwrap());
    }
    lifecycle.begin_drain();
    fixture.runtime.begin_finite_shutdown_exit().unwrap();
    let before = fixture.runtime.accounting().unwrap();
    assert!(
        client.capture_retained_shutdown().is_err(),
        "all 256 paid slots occupied"
    );
    assert_eq!(fixture.runtime.accounting().unwrap().used, before.used);
    assert!(fixture
        .runtime
        .accounting()
        .unwrap()
        .finalization_support
        .is_some());
    for slot in slots.drain(..) {
        slot.cancel_unbound().unwrap();
    }
    client
        .capture_retained_shutdown()
        .expect("same S captured after actual slots release");
    let OriginalOutput {
        runtime,
        owner,
        preparation,
        output,
        root,
        ..
    } = fixture;
    drop((retained, output, owner, preparation));
    client.request_retained_shutdown();
    client
        .wait_retained_shutdown(deadline())
        .await
        .expect("actual local S handle closure");
    client
        .capture_retained_shutdown()
        .expect("same consumed S exit proof deduplicates");
    drop(client);
    lifecycle
        .shutdown(deadline())
        .await
        .expect("actual fixed storage/header destruction");
    assert!(runtime.accounting().unwrap().finalization_support.is_none());
    assert_eq!(runtime.accounting().unwrap().held, 1, "S remains charged");
    drop(lifecycle);
    Arc::try_unwrap(runtime)
        .ok()
        .expect("pool aliases gone")
        .drain()
        .unwrap();
    drop(root);
}

#[tokio::test]
async fn retained_shutdown_stale_binding_cannot_close_original_s() {
    use crate::adaptive_resources::runtime::operations::finite_retained_exit::RetainedExitRecord;
    let fixture = OriginalOutput::produced().await;
    fixture.freeze().await;
    let retained = fixture.owner.retire_output(deadline()).await.unwrap();
    fixture.runtime.begin_finite_shutdown_exit().unwrap();
    let mut selected = None;
    fixture
        .runtime
        .visit_retained_shutdown(
            |_| false,
            |selection| {
                selected = Some(selection);
                Ok(())
            },
        )
        .unwrap();
    let mut selection = selected.expect("actual S selection");
    let before = fixture.runtime.accounting().unwrap();
    selection.identity.binding.reservation = selection
        .identity
        .binding
        .reservation
        .checked_add(1)
        .unwrap();
    let mut record = RetainedExitRecord::new(selection);
    assert!(fixture
        .runtime
        .finish_retained_shutdown(&mut record, deadline())
        .await
        .is_err());
    assert_eq!(fixture.runtime.accounting().unwrap().used, before.used);
    drop(record);
    fixture.finish(retained).await;
}

async fn retained_exit_service_after_actual_work_drop(
    port: crate::adaptive_resources::runtime::ordinary_finite_collector::CoreServicePort,
    settled: Arc<tokio::sync::Notify>,
) {
    while let Some(work) = port.wait_work().await {
        assert!(port.is_retained_shutdown(&work).unwrap());
        let guard = port.gate(&work).unwrap().lock_owned().await;
        port.finish_retained_shutdown(&work, deadline())
            .await
            .unwrap();
        drop(guard);
        drop(work);
        settled.notify_one();
    }
}

#[tokio::test]
async fn retained_shutdown_partial_capture_refusal_keeps_completed_original_exit() {
    use crate::adaptive_resources::runtime::ordinary_finite_collector::{
        BuildGateDirectory, OrdinaryFinalizerLifecycle, ORDINARY_COLLECTOR_SLOTS,
    };
    let fixture = OriginalOutput::produced().await;
    fixture.freeze().await;
    let retained = fixture.owner.retire_output(deadline()).await.unwrap();
    let settled = Arc::new(tokio::sync::Notify::new());
    let mut lifecycle = OrdinaryFinalizerLifecycle::new(BuildGateDirectory::default());
    let client = lifecycle
        .start(
            &fixture.runtime,
            Arc::clone(&settled),
            retained_exit_service_after_actual_work_drop,
            deadline(),
        )
        .await
        .unwrap();
    let mut occupied = Vec::new();
    for index in 0..ORDINARY_COLLECTOR_SLOTS - 1 {
        occupied.push(client.reserve(&format!("prefix-occupied-{index}")).unwrap());
    }
    lifecycle.begin_drain();
    fixture.runtime.begin_finite_shutdown_exit().unwrap();
    let mut later = None;
    fixture
        .runtime
        .visit_retained_shutdown(
            |_| false,
            |selection| {
                later = Some(selection);
                Ok(())
            },
        )
        .unwrap();
    let mut later = later.unwrap();
    // A later, different binding is a negative census candidate only. It must
    // never acquire native-close authority or displace the real completed S.
    later.identity.binding.reservation = later.identity.binding.reservation.checked_add(1).unwrap();
    client
        .capture_retained_shutdown()
        .expect("first actual S occupies final free record");
    let OriginalOutput {
        runtime,
        owner,
        preparation,
        output,
        root,
        ..
    } = fixture;
    drop((retained, output, owner, preparation));
    client.request_retained_shutdown();
    tokio::time::timeout(Duration::from_secs(5), settled.notified())
        .await
        .expect("actual S close, gate and work selectors dropped");
    client.wait_retained_shutdown(deadline()).await.unwrap();
    let before = runtime.accounting().unwrap();
    assert!(
        client.capture_retained_selection_fixture(later).is_err(),
        "a completed S exit is not a free record for a later candidate"
    );
    assert_eq!(runtime.accounting().unwrap().used, before.used);
    assert_eq!(runtime.accounting().unwrap().held, 1);
    client
        .capture_retained_shutdown()
        .expect("first completed identity survives prefix refusal");
    occupied.pop().unwrap().cancel_unbound().unwrap();
    client
        .capture_retained_shutdown()
        .expect("retry deduplicates original closed S after room returns");
    for slot in occupied {
        slot.cancel_unbound().unwrap();
    }
    drop(client);
    lifecycle
        .shutdown(deadline())
        .await
        .expect("original actor and actual pool storage close");
    assert!(runtime.accounting().unwrap().finalization_support.is_none());
    assert_eq!(
        runtime.accounting().unwrap().held,
        1,
        "durable S remains charged"
    );
    drop(lifecycle);
    Arc::try_unwrap(runtime)
        .ok()
        .expect("all original pool aliases destroyed")
        .drain()
        .unwrap();
    drop(root);
}
