//! A daemon that exits between a rolling copy's scratch retirement and its
//! graph settlement, and the next daemon's startup that settles it.
//!
//! The original daemon is a real child process: it runs a real copy to the
//! stuck state and exits holding the original close ticket. The restarted
//! daemon is another process in the namespace test, and this process under
//! recorded identities in the other one.
use super::*;
use crate::adaptive_resources::runtime::{daemon_owner, tests::options};
use crate::resource_custody::{InstallationContext, OwnerIdentity};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const MODULE: &str = "adaptive_resources::runtime::operations::copy_vod::restart_tests";
const PHASE: &str = "PLURX_COPY_RESTART_PHASE";
const ROOT: &str = "PLURX_COPY_RESTART_ROOT";
const NODE: &str = "copy-cleanup-node";
const CLUSTER: &str = "copy-cleanup-cluster";
const AUDIT_KIND: &str = "rolling_copy_pid_namespace_extinct_v1";

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

fn database(root: &Path) -> PathBuf {
    root.join("resource-custody").join("obligations.sqlite3")
}

/// Phase and settlement document of the only obligation in the journal.
fn obligation(root: &Path) -> (String, Option<String>) {
    rusqlite::Connection::open(database(root))
        .expect("journal database")
        .query_row("SELECT phase,settlement_json FROM obligations", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .expect("one rolling copy obligation")
}

fn assert_settled_by_extinction(root: &Path) {
    let (phase, settlement) = obligation(root);
    assert_eq!(phase, "settled");
    let settlement = settlement.expect("settlement audit");
    assert!(settlement.contains(AUDIT_KIND), "{settlement}");
}

/// Open the journal as `owner`, which runs startup settlement and replays
/// history, and report whether an obligation is still held.
fn start_daemon(root: &Path, owner: OwnerIdentity) -> bool {
    let runtime = NodeResourceRuntime::open_with_rendition_root(
        options(root, owner, InstallationContext::Existing),
        root.join("renditions"),
    )
    .expect("a held or settled copy never stops startup");
    let held = runtime.has_recovered_obligations();
    runtime.drain().expect("join the restarted journal");
    held
}

/// The original daemon. Never returns: the process ends while the graph is
/// sealed, its scratch is retired and closed, and no settlement was sent.
async fn exit_before_settlement(root: &Path) -> ! {
    let (runtime, request) = NodeResourceRuntime::fixture_actual_copy_request(root, false).await;
    let mut owner = runtime
        .prepare_copy_vod(request, deadline())
        .await
        .expect("original copy");
    let preparation = NodeResourceRuntime::fixture_copy_original_preparation(&owner);
    let gate = runtime.fixture_pause_copy_start(CopyStartFixtureStage::RootRegistered);
    {
        let mut start = Box::pin(owner.start(deadline()));
        tokio::select! {
            result = &mut start => panic!("start finished before its root registered: {result:?}"),
            () = gate.reached() => {}
            () = tokio::time::sleep(Duration::from_secs(15)) => panic!("copy root never registered"),
        }
    }
    drop(gate);
    let ticket = owner
        .prepare_retirement(true, deadline())
        .await
        .expect("scratch retired and graph sealed");
    {
        let bundle = preparation.state.lock().await;
        let bootstrap = &bundle.roles[0].bootstrap;
        assert_eq!(bootstrap.len(), 1);
        for member in bootstrap.values() {
            assert_eq!(
                member.fold().expect("scratch fold").state().asset.lifecycle,
                v2::scratch::ScratchLifecycleV1::RetiredClosed
            );
        }
    }
    assert_eq!(obligation(root), ("sealed".into(), None));
    std::fs::write(root.join("stopped-before-settlement"), b"").expect("seed marker");
    // No destructor runs, as when a container is killed: the ticket, the
    // owner and the journal are still live here.
    std::mem::forget(ticket);
    std::process::exit(0)
}

/// Body of the child processes below; inert as an ordinary test.
#[tokio::test]
async fn copy_restart_child() {
    let (Some(phase), Some(root)) = (std::env::var_os(PHASE), std::env::var_os(ROOT)) else {
        return;
    };
    let root = PathBuf::from(root);
    let namespaced = std::process::id() == 1;
    match phase.to_str().expect("phase name") {
        "stop" => exit_before_settlement(&root).await,
        "stop-as-init" => {
            assert!(namespaced, "the original daemon is init of its namespace");
            exit_before_settlement(&root).await
        }
        "start-as-init" => {
            assert!(namespaced, "the restarted daemon is init of its namespace");
            assert!(
                !start_daemon(&root, daemon_owner(NODE.into(), CLUSTER.into())),
                "startup settles the interrupted copy"
            );
            assert_settled_by_extinction(&root);
            std::fs::write(root.join("restarted"), b"").expect("restart marker");
        }
        other => panic!("unknown phase {other}"),
    }
}

fn run_child(mut command: Command, root: &Path, phase: &str) {
    let output = command
        .arg(std::env::current_exe().expect("test harness"))
        .args(["--exact", &format!("{MODULE}::copy_restart_child")])
        .args(["--nocapture", "--test-threads=1"])
        .env(PHASE, phase)
        .env(ROOT, root)
        .output()
        .expect("run the daemon child");
    assert!(
        output.status.success(),
        "{phase} child failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Always runs. The old daemon and both later ones are recorded as init of
/// distinct namespaces, the identities a container restart leaves behind.
/// Only a process that really is PID 1 may witness for itself, so the first
/// restart must keep the obligation held and the second settles it.
#[test]
fn copy_stopped_before_settlement_is_settled_by_a_later_daemon() {
    let root = crate::test_tempdir().expect("journal root");
    let root = std::fs::canonicalize(root.path()).expect("canonical root");
    run_child(Command::new("env"), &root, "stop");
    assert!(root.join("stopped-before-settlement").exists());
    let marker = {
        let connection = rusqlite::Connection::open(database(&root)).expect("journal database");
        let json: String = connection
            .query_row("SELECT daemon_process_json FROM owners", [], |row| {
                row.get(0)
            })
            .expect("original owner");
        let mut process: crate::resource_custody::ProcessIdentity =
            serde_json::from_str(&json).expect("original process");
        let recorded = json.replace(&format!("\"pid\":{}", process.pid), "\"pid\":1");
        process.pid = 1;
        assert_eq!(
            serde_json::from_str::<crate::resource_custody::ProcessIdentity>(&recorded)
                .expect("recorded init"),
            process
        );
        connection
            .execute("UPDATE owners SET daemon_process_json=?1", [recorded])
            .expect("record the original daemon as init");
        process.creation_marker.expect("original start marker")
    };
    let later = |start: u64| {
        let mut owner = daemon_owner(NODE.into(), CLUSTER.into());
        owner.owner_id = Uuid::new_v4();
        owner.daemon_process.pid = 1;
        owner.daemon_process.creation_marker = Some(marker + start);
        owner.platform_domain.namespace = Some(format!("fixture-namespace-{start}"));
        owner
    };
    assert!(
        start_daemon(&root, later(1)),
        "a daemon that is not really init is no witness for itself"
    );
    assert_eq!(obligation(&root).0, "sealed");
    assert!(!start_daemon(&root, later(2)));
    assert_settled_by_extinction(&root);
    // Another start replays and validates the recorded settlement.
    assert!(!start_daemon(&root, later(3)));
    assert_settled_by_extinction(&root);
}

/// The same stop and restart as two real init processes of two real PID
/// namespaces. Needs permission to create namespaces, which an ordinary
/// container denies: there it returns early unless
/// `PLURX_REQUIRE_PID_NAMESPACE_TEST` is set.
#[test]
fn copy_stopped_before_settlement_is_settled_in_a_new_pid_namespace() {
    let isolated = || {
        let mut command = Command::new("unshare");
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } != 0 {
            command.args(["--user", "--map-root-user"]);
        }
        command.args(["--pid", "--fork", "--mount-proc"]);
        command
    };
    let permitted = isolated()
        .arg("true")
        .output()
        .is_ok_and(|output| output.status.success());
    if !permitted {
        assert!(
            std::env::var_os("PLURX_REQUIRE_PID_NAMESPACE_TEST").is_none(),
            "this host cannot create a PID namespace"
        );
        eprintln!("skipped: this host cannot create a PID namespace");
        return;
    }
    let root = crate::test_tempdir().expect("journal root");
    let root = std::fs::canonicalize(root.path()).expect("canonical root");
    run_child(isolated(), &root, "stop-as-init");
    assert!(root.join("stopped-before-settlement").exists());
    assert_eq!(obligation(&root).0, "sealed");
    run_child(isolated(), &root, "start-as-init");
    assert!(root.join("restarted").exists());
    assert_settled_by_extinction(&root);
    // A third daemon replays and validates the recorded settlement.
    std::fs::remove_file(root.join("restarted")).expect("clear the marker");
    run_child(isolated(), &root, "start-as-init");
    assert!(root.join("restarted").exists());
}
