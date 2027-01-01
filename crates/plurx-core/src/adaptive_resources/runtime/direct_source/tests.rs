//! Actual native direct-source contracts. Authored for final qualification;
//! these fixtures never construct a physical close receipt or substitute FD.

use super::*;
use crate::resource_custody::InstallationContext;
use std::time::Duration;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

fn actual_runtime(root: &std::path::Path) -> Arc<NodeResourceRuntime> {
    let runtime = NodeResourceRuntime::open(super::super::tests::options(
        root,
        super::super::daemon_owner("fixture-node".into(), "fixture-cluster".into()),
        InstallationContext::FirstInstallation,
    ))
    .expect("actual journal and daemon lock");
    runtime
        .update_capacity(
            1,
            Metric::Known(ResourceVector {
                cpu_ns_per_second: 2_000_000_000,
                peak_memory_bytes: 128 * 1024 * 1024,
                handles: 16,
                processes: 0,
                hardware_slots: 0,
                tuner_slots: 0,
                scratch_bytes: 0,
            }),
        )
        .expect("observed fixture capacity");
    Arc::new(runtime)
}

fn local_request(path: PathBuf, file_id: i64, chunks: usize) -> DirectSourceRequest {
    let path_len = path.to_str().expect("fixture UTF-8").len();
    let media_file_id = file_id.to_string();
    let memory = DirectSourceRequest::minimum_memory_bytes(
        path_len,
        media_file_id.capacity(),
        1,
        4096,
        chunks,
        0,
    )
    .expect("fixed direct footprint");
    DirectSourceRequest {
        binding: DirectSourceBinding::Local {
            authenticated_user_id: 7,
            file_id,
        },
        path,
        media_file_id,
        // Local authorization permits a stale scanner row. Only the original
        // admitted FD establishes S1, while the HTTP layer checks stored size.
        scanner_size: 0,
        scanner_mtime: 0,
        demand: WorkloadDemand {
            resources: Metric::Known(ResourceVector {
                cpu_ns_per_second: 0,
                peak_memory_bytes: memory,
                handles: 1,
                ..ResourceVector::default()
            }),
            limit_epoch: 1,
            trial: false,
        },
        max_bodies: 1,
        chunk_bytes: 4096,
        outstanding_chunks: chunks,
        application_owner_bytes: 0,
    }
}

#[tokio::test]
async fn actual_direct_owners_share_one_cpu_domain_until_last_known_close_and_app_drop() {
    let root = crate::test_tempdir().expect("actual isolated journal");
    let first = root.path().join("first.bin");
    let second = root.path().join("second.bin");
    std::fs::write(&first, b"first").expect("fixture file");
    std::fs::write(&second, b"second").expect("fixture file");
    let runtime = actual_runtime(root.path());
    let (first_owner, first_app) = runtime
        .prepare_direct_source(local_request(first, 1, 1), deadline())
        .expect("first atomic domain and source prepare");
    let (second_owner, second_app) = runtime
        .prepare_direct_source(local_request(second, 2, 1), deadline())
        .expect("second exact-domain source prepare");
    assert_eq!(
        runtime.accounting().expect("held").used.cpu_ns_per_second,
        1_000_000_000
    );
    assert_eq!(runtime.accounting().expect("held").used.handles, 2);
    assert_eq!(
        runtime
            .affected_owner_inventory()
            .snapshot()
            .unwrap()
            .records()
            .count(),
        3
    );
    first_owner
        .open(deadline())
        .await
        .expect("first original FD");
    second_owner
        .open(deadline())
        .await
        .expect("second original FD");
    let journal =
        rusqlite::Connection::open(root.path().join("resource-custody/obligations.sqlite3"))
            .unwrap();
    assert_eq!(
        journal
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        7
    );
    let mut statement = journal
        .prepare("SELECT adapter,phase FROM members ORDER BY adapter,member_id")
        .unwrap();
    let persisted = statement
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        persisted
            .iter()
            .filter(|(adapter, _)| adapter == "direct_read_domain")
            .count(),
        1
    );
    assert_eq!(
        persisted
            .iter()
            .filter(|(adapter, _)| adapter == "direct_source_file")
            .count(),
        2
    );
    assert!(persisted
        .iter()
        .filter(|(adapter, _)| adapter == "direct_source_file")
        .all(|(_, phase)| phase == "acquired"));
    drop(statement);
    drop(journal);
    let mut first_ticket = first_owner
        .prepare_retirement(deadline())
        .await
        .expect("first native close");
    drop(first_owner);
    assert!(first_ticket
        .finish_retirement(Instant::now() + Duration::from_millis(20))
        .await
        .is_err());
    assert_eq!(
        runtime.accounting().expect("app still held").used.handles,
        2
    );

    assert_eq!(
        runtime
            .affected_owner_inventory()
            .snapshot()
            .unwrap()
            .records()
            .count(),
        3,
        "the application lease blocks final census removal"
    );
    drop(first_app);
    first_ticket
        .finish_retirement(deadline())
        .await
        .expect("first known settlement");
    assert_eq!(
        runtime
            .accounting()
            .expect("domain and second source")
            .used
            .cpu_ns_per_second,
        1_000_000_000
    );
    assert_eq!(runtime.accounting().expect("second source").used.handles, 1);
    assert_eq!(
        runtime
            .affected_owner_inventory()
            .snapshot()
            .unwrap()
            .records()
            .count(),
        3,
        "the first source's shared bundle remains under the original domain selector"
    );
    let mut second_ticket = second_owner
        .prepare_retirement(deadline())
        .await
        .expect("second native close");
    drop(second_owner);
    drop(second_app);
    second_ticket
        .finish_retirement(deadline())
        .await
        .expect("last source and domain settlement");
    second_ticket
        .finish_retirement(deadline())
        .await
        .expect("known finish is idempotent");
    assert_eq!(
        runtime.accounting().expect("all refunded").used,
        ResourceVector::default()
    );
    assert_eq!(
        runtime
            .affected_owner_inventory()
            .snapshot()
            .unwrap()
            .records()
            .count(),
        0,
        "only actual final rich-bundle closure retires the census owners"
    );
}

#[tokio::test]
async fn cancelled_waiter_keeps_original_read_job_and_full_chunk_credit_until_join() {
    let root = crate::test_tempdir().expect("actual isolated journal");
    let path = root.path().join("read.bin");
    std::fs::write(&path, b"read content").expect("fixture file");
    let runtime = actual_runtime(root.path());
    let (owner, app) = runtime
        .prepare_direct_source(local_request(path, 3, 1), deadline())
        .expect("actual source prepare");
    let owner = Arc::new(owner);
    owner.open(deadline()).await.expect("original FD");
    let gate = DirectSourceReadGate::new();
    owner
        .install_read_gate(Arc::clone(&gate))
        .expect("original-job gate");
    let body = owner.begin_body().expect("counted body");
    let external = Arc::new(Semaphore::new(1));
    let permit = Arc::clone(&external)
        .acquire_owned()
        .await
        .expect("external native-read permit");
    let waiter_owner = Arc::clone(&owner);
    let waiter =
        tokio::spawn(async move { waiter_owner.read_at(&body, 0, 1, permit, deadline()).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        while !gate.entered() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("real registered read entered");
    waiter.abort();
    let _ = waiter.await;
    assert_eq!(
        external.available_permits(),
        0,
        "original job still owns permit"
    );
    assert!(owner
        .prepare_retirement(Instant::now() + Duration::from_millis(20))
        .await
        .is_err());
    assert_eq!(runtime.accounting().expect("no refund").used.handles, 1);
    assert_eq!(
        runtime
            .affected_owner_inventory()
            .snapshot()
            .unwrap()
            .records()
            .count(),
        2,
        "the cancelled original read still retains source and domain owners"
    );
    gate.release();
    let mut ticket = owner
        .prepare_retirement(deadline())
        .await
        .expect("same original job joined");
    assert!(gate.complete() && gate.file_closed());
    assert_eq!(external.available_permits(), 1);
    drop(owner);
    drop(app);
    ticket
        .finish_retirement(deadline())
        .await
        .expect("known typed close");
    assert_eq!(
        runtime.accounting().expect("all refunded").used,
        ResourceVector::default()
    );
    assert_eq!(
        runtime
            .affected_owner_inventory()
            .snapshot()
            .unwrap()
            .records()
            .count(),
        0,
        "only actual final rich-bundle closure retires the census owners"
    );
}

#[tokio::test]
async fn one_byte_chunks_consume_full_configured_slot_cardinality() {
    let root = crate::test_tempdir().expect("actual isolated journal");
    let path = root.path().join("chunks.bin");
    std::fs::write(&path, b"ab").expect("fixture file");
    let runtime = actual_runtime(root.path());
    let (owner, app) = runtime
        .prepare_direct_source(local_request(path, 4, 1), deadline())
        .expect("actual source prepare");
    owner.open(deadline()).await.expect("original FD");
    let body = owner.begin_body().expect("counted body");
    let external = Arc::new(Semaphore::new(1));
    let first = owner
        .read_at(
            &body,
            0,
            1,
            Arc::clone(&external).acquire_owned().await.unwrap(),
            deadline(),
        )
        .await
        .expect("one-byte read with full slot charge");
    assert!(
        owner
            .read_at(
                &body,
                1,
                1,
                Arc::clone(&external).acquire_owned().await.unwrap(),
                deadline()
            )
            .await
            .is_err(),
        "a second one-byte read cannot borrow the first full slot"
    );
    drop(first);
    drop(body);
    let mut ticket = owner
        .prepare_retirement(deadline())
        .await
        .expect("actual close");
    drop(owner);
    drop(app);
    ticket
        .finish_retirement(deadline())
        .await
        .expect("known settlement");
    assert_eq!(
        runtime.accounting().expect("all refunded").used,
        ResourceVector::default()
    );
    assert_eq!(
        runtime
            .affected_owner_inventory()
            .snapshot()
            .unwrap()
            .records()
            .count(),
        0,
        "only actual final rich-bundle closure retires the census owners"
    );
}

/// Runs a real short-lived daemon fixture in this test binary. process::exit
/// deliberately skips Rust Drop, leaving the journal's original holds while
/// the kernel closes the actual source descriptor and read-thread domain.
#[test]
fn restart_closes_only_positive_old_direct_domains_and_validates_close_history() {
    const CHILD_ROOT: &str = "PLURX_DIRECT_EXIT_FIXTURE_ROOT";
    if let Some(path) = std::env::var_os(CHILD_ROOT) {
        let root = PathBuf::from(path);
        let runtime = actual_runtime(&root);
        let source = root.join("source.bin");
        std::fs::write(&source, b"actual old daemon descriptor").unwrap();
        let (owner, _application) = runtime
            .prepare_direct_source(local_request(source, 42, 1), deadline())
            .expect("real admitted source and execution domain");
        assert_eq!(runtime.recovered.obligations.len(), 0);
        let executor = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        executor.block_on(async {
            let owner = Arc::new(owner);
            owner
                .open(deadline())
                .await
                .expect("actual original source FD");
            let gate = DirectSourceReadGate::new();
            owner.install_read_gate(Arc::clone(&gate)).unwrap();
            let body = owner.begin_body().unwrap();
            let permit = Arc::new(Semaphore::new(1)).acquire_owned().await.unwrap();
            let reader = Arc::clone(&owner);
            let _waiter =
                tokio::spawn(async move { reader.read_at(&body, 0, 1, permit, deadline()).await });
            tokio::time::timeout(Duration::from_secs(5), async {
                while !gate.entered() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("original registered native read is running at daemon exit");
            std::process::exit(99);
        });
        unreachable!("fixture exit skips all native and application Drop");
    }
    for current_boot_known in [true, false] {
        let root = crate::test_tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "adaptive_resources::runtime::direct_source::tests::restart_closes_only_positive_old_direct_domains_and_validates_close_history", "--nocapture"])
            .env(CHILD_ROOT, root.path())
            .status().expect("actual old daemon subprocess");
        assert_eq!(status.code(), Some(99));
        let mut current =
            super::super::daemon_owner("fixture-node".into(), "fixture-cluster".into());
        if !current_boot_known {
            current.os_boot = crate::resource_custody::BootIdentity::Unknown {
                reason: "fixture current boot observation unavailable".into(),
            };
        }
        let (journal, recovered) = crate::resource_custody::CustodyJournal::open(
            super::super::tests::options(root.path(), current, InstallationContext::Existing),
        )
        .expect("strict original journal reconstruction");
        if !current_boot_known {
            assert_eq!(
                recovered.obligations.len(),
                2,
                "unknown boot retains source and CPU domain"
            );
            assert!(recovered.total.peak_memory_bytes > 0);
            assert!(recovered.total.cpu_ns_per_second > 0);
            drop(journal);
            continue;
        }
        assert!(recovered.obligations.is_empty());
        assert_eq!(recovered.total, ResourceVector::default());
        // Join the journal worker: a plain drop leaves SQLite's last close
        // racing the reopen below, which could then fail for that reason
        // instead of the rewritten history.
        journal.drain().expect("journal worker joined");
        let db =
            rusqlite::Connection::open(root.path().join("resource-custody/obligations.sqlite3"))
                .unwrap();
        let (obligation, encoded): (Vec<u8>, String) = db
            .query_row(
                "SELECT obligation_id,settlement_json FROM obligations ORDER BY sequence LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        let mut audit: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        let prior = audit["prior_sequence"].as_i64().unwrap();
        audit["prior_sequence"] = serde_json::json!(prior + 1);
        let corrupted = serde_json::to_string(&audit).unwrap();
        db.execute(
            "UPDATE obligations SET settlement_json=?2 WHERE obligation_id=?1",
            rusqlite::params![obligation, corrupted],
        )
        .unwrap();
        db.execute(
            "UPDATE members SET proof_json=?2 WHERE obligation_id=?1",
            rusqlite::params![obligation, corrupted],
        )
        .unwrap();
        drop(db);
        let mut next = super::super::daemon_owner("fixture-node".into(), "fixture-cluster".into());
        next.owner_id = Uuid::new_v4();
        let error = crate::resource_custody::CustodyJournal::open(super::super::tests::options(
            root.path(),
            next,
            InstallationContext::Existing,
        ))
        .err()
        .expect("rewritten close history cannot become a valid empty reconstruction");
        assert_eq!(
            error.kind,
            crate::resource_custody::ErrorKind::UnreadableAuthority,
            "the rewritten history itself is refused: {error:?}"
        );
    }
}

const ENDED_DIRECT_ROOT: &str = "PLURX_ENDED_DIRECT_FIXTURE_ROOT";
const ENDED_DIRECT_STEP: &str = "PLURX_ENDED_DIRECT_FIXTURE_STEP";

/// Run the step of a daemon, if this process is one.
fn ran_as_ended_direct_daemon() -> bool {
    let Some(root) = std::env::var_os(ENDED_DIRECT_ROOT).map(PathBuf::from) else {
        return false;
    };
    let step = std::env::var(ENDED_DIRECT_STEP).expect("a step");
    if let Some(kind) = step.strip_prefix("reopen-") {
        reopen_after_a_direct_play(&root, kind);
        return true;
    }
    leave_a_direct_play_open(&root, &step)
}

fn ended_direct_daemon(test: &str, root: &std::path::Path, step: &str) -> std::process::Command {
    let test = format!("adaptive_resources::runtime::direct_source::tests::{test}");
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", &test, "--include-ignored", "--nocapture"])
        .env(ENDED_DIRECT_ROOT, root)
        .env(ENDED_DIRECT_STEP, step);
    command
}

/// A direct play that was open when its daemon ended holds nothing once that
/// daemon's container or boot is gone: its rows are settled, nothing is
/// charged, and nothing keeps this node from draining for a planned restart. A
/// daemon that was not its container's init proves no such thing: its rows stay
/// as they were.
///
/// Every restarted daemon here is PID 1 of a real container and is its own
/// witness, as in production. Only the reboot and the shim are made up.
#[test]
#[ignore = "needs a PID and mount namespace; run by make container-restart-check"]
fn a_direct_play_of_an_ended_container_or_boot_is_no_longer_charged() {
    const TEST: &str = "a_direct_play_of_an_ended_container_or_boot_is_no_longer_charged";
    if ran_as_ended_direct_daemon() {
        return;
    }
    for kind in ["container", "boot", "shim"] {
        let root = crate::test_tempdir().unwrap();
        std::fs::write(root.path().join("source.bin"), b"one film").unwrap();
        let command = |step: &str| ended_direct_daemon(TEST, root.path(), step);
        // Held to the end: it keeps its namespace token from being reused.
        let _old_container = if kind == "container" {
            let mut container = crate::pid_namespace_fixture::spawn(&mut command(kind));
            container.kill_when(&root.path().join("ready"));
            Some(container)
        } else {
            let status = command(kind).status().expect("old daemon subprocess");
            assert_eq!(status.code(), Some(99), "{kind}");
            None
        };
        let status =
            crate::pid_namespace_fixture::spawn(&mut command(&format!("reopen-{kind}"))).wait();
        assert!(status.success(), "{kind}: the restarted daemon failed");
    }
}

/// The same without a container, so that every Linux host can run it. The
/// journal names the container of the old daemon and of a later one.
#[test]
fn a_direct_play_of_a_recorded_container_or_boot_is_no_longer_charged() {
    const TEST: &str = "a_direct_play_of_a_recorded_container_or_boot_is_no_longer_charged";
    if ran_as_ended_direct_daemon() {
        return;
    }
    for kind in ["recorded", "boot", "shim"] {
        let root = crate::test_tempdir().unwrap();
        std::fs::write(root.path().join("source.bin"), b"one film").unwrap();
        let run = |step: &str| {
            let status = ended_direct_daemon(TEST, root.path(), step).status();
            status.expect("daemon subprocess").code()
        };
        assert_eq!(run(kind), Some(99), "{kind}");
        if kind != "boot" {
            let mut later =
                super::super::daemon_owner("fixture-node".into(), "fixture-cluster".into());
            later.owner_id = Uuid::new_v4();
            later.daemon_process.pid = 1;
            later.daemon_process.creation_marker = Some(2);
            later.platform_domain.namespace = Some("7:2".into());
            let (journal, _) = crate::resource_custody::CustodyJournal::open(
                super::super::tests::options(root.path(), later, InstallationContext::Existing),
            )
            .expect("a later container");
            journal.drain().expect("journal closed");
        }
        let step = format!("reopen-{kind}");
        assert_eq!(run(&step), Some(0), "{kind}: the restarted daemon failed");
    }
}

fn leave_a_direct_play_open(root: &std::path::Path, kind: &str) -> ! {
    let mut owner = super::super::daemon_owner("fixture-node".into(), "fixture-cluster".into());
    if kind == "container" {
        assert_eq!(std::process::id(), 1, "a real container init");
    } else {
        // Never the restarted daemon's own namespace, or the ordinary
        // same-namespace closure would settle this before the rule sees it.
        owner.daemon_process.pid = if kind == "shim" { 7 } else { 1 };
        owner.daemon_process.creation_marker = Some(1);
        owner.platform_domain.namespace = Some("7:1".into());
    }
    if kind == "boot" {
        owner.os_boot = BootIdentity::Known {
            value: Uuid::new_v4(),
            provider: "linux_kernel_boot_id".into(),
            version: 1,
        };
    }
    let runtime = NodeResourceRuntime::open(super::super::tests::options(
        root,
        owner,
        InstallationContext::FirstInstallation,
    ))
    .expect("old daemon");
    runtime
        .update_capacity(1, one_direct_play_capacity())
        .expect("fixture capacity");
    let runtime = Arc::new(runtime);
    let (source, _application) = runtime
        .prepare_direct_source(local_request(root.join("source.bin"), 42, 1), deadline())
        .expect("admitted source and its read domain");
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(source.open(deadline()))
        .expect("open source file");
    if kind == "container" {
        std::fs::write(root.join("ready"), b"").expect("ready for the kill");
        loop {
            std::thread::park();
        }
    }
    std::process::exit(99);
}

fn one_direct_play_capacity() -> Metric<ResourceVector> {
    Metric::Known(ResourceVector {
        cpu_ns_per_second: 2_000_000_000,
        peak_memory_bytes: 128 * 1024 * 1024,
        handles: 16,
        ..ResourceVector::default()
    })
}

fn reopen_after_a_direct_play(root: &std::path::Path, kind: &str) {
    if kind == "container" {
        assert_eq!(std::process::id(), 1, "a real container init");
    }
    let ended = kind != "shim";
    let film = root.join("source.bin");
    let rows = || {
        let journal =
            rusqlite::Connection::open(root.join("resource-custody/obligations.sqlite3")).unwrap();
        let mut statement = journal
            .prepare("SELECT owner_id,phase,sequence,settlement_json FROM obligations ORDER BY obligation_id")
            .unwrap();
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        rows
    };
    let left = rows();
    assert_eq!(left.len(), 2, "{kind}: a source and its read domain");
    let runtime = Arc::new(
        NodeResourceRuntime::open(super::super::tests::options(
            root,
            super::super::daemon_owner("fixture-node".into(), "fixture-cluster".into()),
            InstallationContext::Existing,
        ))
        .expect("restarted daemon"),
    );
    let old = Uuid::from_slice(&left[0].0).expect("the ended daemon");
    let unsettled = if ended { 0 } else { 2 };
    assert_eq!(runtime.recovery().obligations.len(), unsettled, "{kind}");
    let accounting = runtime.accounting().expect("restored");
    // The restart gate counts exactly this number.
    assert_eq!(accounting.unknown_held, unsettled, "{kind}");
    assert_eq!(
        accounting.used == ResourceVector::default(),
        ended,
        "{kind}"
    );
    assert_eq!(runtime.previous_instance_settled(old), ended, "{kind}");
    assert_eq!(runtime.has_unreconciled_custody(), !ended, "{kind}");
    assert_eq!(runtime.has_recovered_obligations(), !ended, "{kind}");
    assert_eq!(runtime.ended_custody().unsettled, 0, "{kind}");
    assert_eq!(runtime.protects_output_path(&film), !ended, "{kind}");
    if !ended {
        assert_eq!(rows(), left, "{kind}: the journal is unchanged");
        return;
    }
    for (_, phase, _, settlement) in rows() {
        assert!(phase == "settled" && settlement.is_some(), "{kind}");
    }

    // The same film, open in this instance, is charged on its own account.
    runtime
        .update_capacity(1, one_direct_play_capacity())
        .expect("fixture capacity");
    let (_source, _application) = runtime
        .prepare_direct_source(local_request(film, 42, 1), deadline())
        .expect("a new direct play");
    assert_eq!(runtime.accounting().expect("live").used.handles, 1);
    assert!(runtime.previous_instance_settled(old), "{kind}");
    assert!(!runtime.previous_instance_settled(runtime.owner().owner_id));
}

// These are negative constructor checks on the actual runtime and original
// request. No absence receipt is manufactured from a missing returned owner.
#[tokio::test]
async fn expired_invalid_and_overflow_direct_requests_are_before_reservation() {
    let root = crate::test_tempdir().expect("isolated runtime");
    let runtime = actual_runtime(root.path());
    let path = root.path().join("unopened.bin");
    std::fs::write(&path, b"actual unopened source").expect("actual source");
    let baseline = runtime.accounting().expect("before requests").used;
    let expired = runtime.prepare_direct_source(local_request(path.clone(), 1, 1), Instant::now());
    assert!(expired
        .err()
        .expect("expired request")
        .definitely_before_reservation());
    let mut invalid = local_request(path.clone(), 1, 1);
    invalid.path = PathBuf::from("relative.bin");
    assert!(runtime
        .prepare_direct_source(invalid, deadline())
        .err()
        .expect("invalid path")
        .definitely_before_reservation());
    // A request may retain more text capacity than its visible ID length.
    // This is the actual constructor boundary, not a synthetic close result:
    // increasing the captured allocation without increasing its demand must
    // refuse BEFORE tagging R or opening the native source/domain.
    let mut retained_capacity = local_request(path.clone(), 1, 1);
    retained_capacity.media_file_id.reserve(1024);
    assert!(retained_capacity.media_file_id.capacity() > retained_capacity.media_file_id.len());
    assert!(runtime
        .prepare_direct_source(retained_capacity, deadline())
        .err()
        .expect("retained original ID capacity exceeds its earlier demand")
        .definitely_before_reservation());
    let mut overflow = local_request(path, 1, 1);
    overflow.application_owner_bytes = u64::MAX;
    assert!(runtime
        .prepare_direct_source(overflow, deadline())
        .err()
        .expect("layout overflow")
        .definitely_before_reservation());
    assert_eq!(
        runtime.accounting().expect("no R/domain charge").used,
        baseline
    );
    assert!(runtime
        .direct_read_domain
        .lock()
        .expect("original domain slot")
        .is_none());
    assert!(
        !DirectSourceError(OperationError::State).definitely_before_reservation(),
        "generic post-reservation state remains uncertain"
    );
}

#[tokio::test]
async fn last_shared_domain_restores_original_selector_after_busy_finalization() {
    let root = crate::test_tempdir().expect("actual isolated journal");
    let path = root.path().join("busy-domain.bin");
    std::fs::write(&path, b"original").unwrap();
    let runtime = actual_runtime(root.path());
    let (owner, app) = runtime
        .prepare_direct_source(local_request(path, 21, 1), deadline())
        .unwrap();
    owner.open(deadline()).await.unwrap();
    let original = owner.preparation.clone();
    let identities: Vec<_> = runtime
        .affected_owner_inventory()
        .snapshot()
        .unwrap()
        .records()
        .map(|record| record.identity)
        .collect();
    assert_eq!(identities.len(), 2);
    let mut ticket = owner.prepare_retirement(deadline()).await.unwrap();
    drop(owner);
    drop(app);
    assert!(
        ticket.finish_retirement(deadline()).await.is_err(),
        "the actual rich shared bundle still has its original selector alias"
    );
    assert!(
        ticket.domain.state.lock().unwrap().preparation.is_some(),
        "busy finalization restores the same domain selector before returning"
    );
    assert!(ticket.domain_finalizer.is_none());
    assert_eq!(
        runtime.accounting().unwrap().used,
        ResourceVector::default()
    );
    let held = runtime.affected_owner_inventory().snapshot().unwrap();
    assert_eq!(
        held.records()
            .map(|record| record.identity)
            .collect::<Vec<_>>(),
        identities
    );
    assert!(held.records().all(|record| record.phase
        == crate::adaptive_resources::owner_inventory::OwnerPhase::UnknownHeld));
    drop(original);
    ticket
        .finish_retirement(deadline())
        .await
        .expect("retry consumes the original unaliased bundle");
    assert_eq!(
        runtime
            .affected_owner_inventory()
            .snapshot()
            .unwrap()
            .records()
            .count(),
        0
    );
    assert!(runtime.direct_read_domain.lock().unwrap().is_none());
    ticket
        .finish_retirement(deadline())
        .await
        .expect("known retirement remains idempotent");
}

/// A source that arrives while the last one is still settling the shared
/// domain is told so, reserves nothing, and opens once the domain has gone.
#[tokio::test]
async fn a_source_arriving_while_the_domain_closes_waits_and_then_opens() {
    let root = crate::test_tempdir().expect("actual isolated journal");
    let path = root.path().join("closing-domain.bin");
    std::fs::write(&path, b"original").unwrap();
    let runtime = actual_runtime(root.path());
    let (owner, app) = runtime
        .prepare_direct_source(local_request(path.clone(), 31, 1), deadline())
        .unwrap();
    owner.open(deadline()).await.unwrap();
    // This alias holds the domain in its closing state for as long as we like.
    let busy = owner.preparation.clone();
    let mut ticket = owner.prepare_retirement(deadline()).await.unwrap();
    drop(owner);
    drop(app);
    assert!(ticket.finish_retirement(deadline()).await.is_err());

    let refused = runtime
        .prepare_direct_source(local_request(path.clone(), 32, 1), deadline())
        .err()
        .expect("a closing domain takes no new source");
    assert!(refused.read_domain_closing());
    assert!(refused.definitely_before_reservation());
    assert_eq!(
        runtime.accounting().unwrap().used,
        ResourceVector::default()
    );
    assert!(runtime
        .direct_read_domain_open(Instant::now() + Duration::from_millis(50))
        .await
        .expect_err("the wait ends at its deadline")
        .read_domain_closing());

    let waiting = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.direct_read_domain_open(deadline()).await }
    });
    tokio::task::yield_now().await;
    assert!(!waiting.is_finished());
    drop(busy);
    ticket.finish_retirement(deadline()).await.unwrap();
    waiting
        .await
        .unwrap()
        .expect("woken when the domain leaves");
    let (next, _next_app) = runtime
        .prepare_direct_source(local_request(path, 32, 1), deadline())
        .expect("the next source opens a new domain");
    next.open(deadline()).await.unwrap();
}

#[tokio::test]
async fn source_retry_finishes_after_other_member_finalizes_shared_domain() {
    let root = crate::test_tempdir().expect("actual isolated journal");
    let first = root.path().join("first-last.bin");
    let second = root.path().join("second-busy.bin");
    std::fs::write(&first, b"first").unwrap();
    std::fs::write(&second, b"second").unwrap();
    let runtime = actual_runtime(root.path());
    let (first_owner, first_app) = runtime
        .prepare_direct_source(local_request(first, 22, 1), deadline())
        .unwrap();
    let (second_owner, second_app) = runtime
        .prepare_direct_source(local_request(second, 23, 1), deadline())
        .unwrap();
    first_owner.open(deadline()).await.unwrap();
    second_owner.open(deadline()).await.unwrap();
    assert_eq!(
        runtime
            .affected_owner_inventory()
            .snapshot()
            .unwrap()
            .records()
            .count(),
        3
    );
    let second_alias = second_owner.preparation.clone();
    let mut second_ticket = second_owner.prepare_retirement(deadline()).await.unwrap();
    drop(second_owner);
    drop(second_app);
    assert!(
        second_ticket.finish_retirement(deadline()).await.is_err(),
        "independent source remains retained after its member leaves the domain"
    );
    assert!(
        second_ticket.preparation.is_some(),
        "same source selector survives busy retirement"
    );
    let mut first_ticket = first_owner.prepare_retirement(deadline()).await.unwrap();
    drop(first_owner);
    drop(first_app);
    first_ticket
        .finish_retirement(deadline())
        .await
        .expect("first source is last domain member in reverse closing order");
    assert!(runtime.direct_read_domain.lock().unwrap().is_none());
    assert!(second_ticket.domain.state.lock().unwrap().forgotten);
    assert_eq!(
        runtime
            .affected_owner_inventory()
            .snapshot()
            .unwrap()
            .records()
            .count(),
        1,
        "the other member's live rich bundle alias is still in the census"
    );
    assert!(
        second_ticket.finish_retirement(deadline()).await.is_err(),
        "known domain closure cannot close the independent remaining bundle"
    );
    drop(second_alias);
    second_ticket
        .finish_retirement(deadline())
        .await
        .expect("original source retries after explicit domain completion");
    assert_eq!(
        runtime
            .affected_owner_inventory()
            .snapshot()
            .unwrap()
            .records()
            .count(),
        0
    );
    assert_eq!(
        runtime.accounting().unwrap().used,
        ResourceVector::default()
    );
}

mod application_tests;
mod refused_tests;
