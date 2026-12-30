//! A software encode, a rolling copy or an indexed copy whose container is
//! killed while its output is on disk. Each daemon here is a separate process
//! in a real PID and mount namespace, so every proof compares facts that the
//! kernel supplied.
//!
//! Those tests are ignored, because the hosts of the ordinary lane refuse
//! namespaces. `make container-restart-check` runs them. The contained jobs run
//! in a cgroup of their own. They need a delegated cgroup that no other test
//! uses at the same time, and a user other than root.
//!
//! The `recorded_` tests at the end run everywhere. They kill a real daemon
//! too, but in the test's own namespaces, and then write the end of a container
//! into the journal.
use super::*;
use crate::adaptive_resources::runtime::finite_vod::{
    cleanup_tests::{original_indexed_fixture_selected, original_software_fixture_selected},
    SoftwareVodEvent, SoftwareVodOwner, INDEXED_OUTPUT_SUFFIX,
};
use crate::adaptive_resources::runtime::operations::{
    finite_retirement_reader_tests::complete_output_plan,
    native_result_fixture::{Gate, Kind},
};
use crate::adaptive_resources::runtime::{daemon_owner, tests::options};
use crate::adaptive_resources::{FamilyRoleDemand, WorkloadDemand};
use crate::pid_namespace_fixture::{spawn, spawn_unprivileged, Container};
use crate::resource_custody::{
    BootIdentity, InstallationContext, MemberKind, OwnerIdentity, RecoveryMethod,
};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const ROOT: &str = "PLURX_CONTAINER_RESTART_ROOT";
const STEP: &str = "PLURX_CONTAINER_RESTART_STEP";
/// Where a restarted daemon stops for its own kill (`container_exit::tests`).
const STOP: &str = "PLURX_CONTAINER_RESTART_STOP";
/// What fails in its removal (`container_exit::tests`).
const FAIL: &str = "PLURX_CONTAINER_RESTART_FAIL";
/// The delegated cgroup of a daemon that contains its jobs.
const CONTAINED: &str = "PLURX_CONTAINER_RESTART_CONTAINED";

/// This daemon is no container's init, although the journal says that the one
/// before it was.
const RECORDED: &str = "PLURX_CONTAINER_RESTART_RECORDED";

/// The boot that this daemon runs on. Without it, that of the test.
const BOOT: &str = "PLURX_CONTAINER_RESTART_BOOT";
/// The other boot id is only a container manager's. The kernel is the same, so
/// what is on disk was written since it started.
const SAME_KERNEL: &str = "PLURX_CONTAINER_RESTART_SAME_KERNEL";
/// What the daemon finds instead of the facts of the test's own host
/// (`container_exit::tests`).
const BOOT_ID_MOUNT: &str = "PLURX_CONTAINER_RESTART_BOOT_ID_MOUNT";
const TIME_NAMESPACE: &str = "PLURX_CONTAINER_RESTART_TIME_NAMESPACE";

fn contained() -> Option<PathBuf> {
    std::env::var_os(CONTAINED).map(PathBuf::from)
}

fn leaves(delegated: &Path) -> usize {
    std::fs::read_dir(delegated)
        .expect("delegated cgroup")
        .filter(|entry| {
            let name = entry.as_ref().expect("cgroup entry").file_name();
            name.to_string_lossy().starts_with("plurx-")
        })
        .count()
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(90)
}

fn step(root: &Path, step: &str) -> Command {
    let entry = format!(
        "{}::container_restart_process_entry",
        module_path!().split_once("::").expect("crate path").1
    );
    let mut command = Command::new(std::env::current_exe().expect("test binary"));
    command
        .args(["--exact", &entry, "--nocapture"])
        .env(ROOT, root)
        .env(STEP, step);
    command
}

/// Every daemon and shim of these tests. Without a step there is none to run.
#[test]
fn container_restart_process_entry() {
    let Some(root) = std::env::var_os(ROOT).map(PathBuf::from) else {
        return;
    };
    let name = std::env::var(STEP).expect("a step");
    if let Some(inner) = name.strip_prefix("shim:") {
        // The container's init is not the daemon, as under a process manager.
        assert_eq!(std::process::id(), 1);
        let status = step(&root, inner).status().expect("daemon under a shim");
        std::process::exit(status.code().unwrap_or(1));
    }
    if name == "restart-in-place" {
        restart_in_place(&root);
    }
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("daemon runtime")
        .block_on(async {
            match name.as_str() {
                writer if writer.starts_with("encode") => {
                    let job = original_software_fixture_selected(
                        &root,
                        complete_output_plan(),
                        contained().as_deref(),
                    );
                    finite(&root, moment(writer), job, false).await;
                }
                writer if writer.starts_with("indexed") => {
                    let job = original_indexed_fixture_selected(&root, contained().as_deref());
                    finite(&root, moment(writer), job, true).await;
                }
                writer if writer.starts_with("copy") => copy(&root, moment(writer)).await,
                "settle" => settle(&root).await,
                "replay" => replay(&root),
                "failed-removal" => failed_removal(&root).await,
                "rebooted" => rebooted(&root).await,
                "launch-elsewhere" => launch_elsewhere(&root).await,
                held => hold(&root, held.strip_prefix("hold:").expect("a known step")).await,
            }
        });
}

/// What the daemon is doing at its kill: `encode+write` is in a write.
fn moment(writer: &str) -> &str {
    writer.split_once('+').map_or("quiet", |(_, moment)| moment)
}

/// An encode or an indexed copy. An indexed copy has only one segment, so it is
/// killed once that is on disk.
async fn finite(
    root: &Path,
    moment: &str,
    (runtime, mut owner, preparation, member): (
        Arc<NodeResourceRuntime>,
        SoftwareVodOwner,
        OwnedPreparation,
        Uuid,
    ),
    indexed: bool,
) {
    // Every other file is on disk before the encoder's own first segment.
    let segment = v2::scratch::OutputKey::Segment { index: 0 };
    let write = matches!(moment, "write" | "unfinished-write")
        .then(|| Gate::install_output(member, segment));
    let mut events = owner.take_events().expect("producer events");
    #[cfg(target_arch = "x86_64")]
    if moment == "hidden-namespace" {
        use crate::adaptive_resources::physical_graph::finite_native::HIDE_CHILD_PID_NAMESPACE;
        let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        HIDE_CHILD_PID_NAMESPACE
            .scope(asked.clone(), owner.start(deadline()))
            .await
            .expect("a process whose namespace is hidden still launches");
        assert!(asked.load(std::sync::atomic::Ordering::Relaxed));
    }
    if moment != "hidden-namespace" {
        owner.start(deadline()).await.expect("software encode");
    }
    loop {
        match tokio::time::timeout_at(deadline().into(), events.recv())
            .await
            .expect("first output of the encode")
        {
            Some(SoftwareVodEvent::Initialized(_)) if indexed && write.is_none() => {}
            Some(_) => break,
            None => panic!("the encode ended without output"),
        }
    }
    if let Some(gate) = write {
        tokio::time::timeout_at(deadline().into(), gate.reached())
            .await
            .expect("the first segment of the encode");
        if moment == "unfinished-write" {
            unfinish(root, segment, gate.identity().0);
        }
        wait_for_the_kill(root).await;
    }
    let init = quiet_with_output(&preparation, member).await;
    if let Some(gate) = retirement_gate(moment, member) {
        signal_encoder(libc::SIGCONT);
        let mut close = Box::pin(owner.prepare_cancel(deadline()));
        tokio::select! {
            result = &mut close => panic!("{moment} was not held: {}", result.is_ok()),
            _ = gate.reached() => {}
        }
        wait_for_the_kill(root).await;
    }
    wait_in(moment, root, &runtime, &preparation, member, init).await;
}

async fn prepared_copy(
    root: &Path,
) -> (
    Arc<NodeResourceRuntime>,
    crate::adaptive_resources::runtime::copy_vod::CopyVodOwner,
    OwnedPreparation,
) {
    #[cfg(target_arch = "x86_64")]
    if let Some(delegated) = contained() {
        let limits =
            crate::process::containment::NativeDomainLimits::new(128 * 1024 * 1024, 16).unwrap();
        return super::runtime_tests::native_copy_fixture(root, &delegated, limits, true).await;
    }
    let (runtime, request) = super::physical_tests::positive_publication_request(root).await;
    let owner = runtime
        .prepare_copy_vod(request, deadline())
        .await
        .expect("rolling copy");
    let preparation = NodeResourceRuntime::fixture_copy_original_preparation(&owner);
    (runtime, owner, preparation)
}

async fn copy(root: &Path, moment: &str) {
    let (runtime, mut owner, preparation) = prepared_copy(root).await;
    if moment == "unobserved" {
        // The journal is the same before the launch and until it has the
        // process: the root is armed and nothing says whether it runs.
        let gate = runtime.fixture_pause_copy_start(CopyStartFixtureStage::RootArmed);
        let mut start = Box::pin(owner.start(deadline()));
        tokio::select! {
            result = &mut start => panic!("the launch was not held: {result:?}"),
            () = gate.reached() => {}
        }
        wait_for_the_kill(root).await;
    }
    owner.start(deadline()).await.expect("copy producer");
    let member = {
        let bundle = preparation.state.lock().await;
        *bundle.roles[0].bootstrap.keys().next().expect("one output")
    };
    let init = quiet_with_output(&preparation, member).await;
    if let Some(gate) = retirement_gate(moment, member) {
        signal_encoder(libc::SIGCONT);
        let mut close = Box::pin(owner.prepare_retirement(true, deadline()));
        tokio::select! {
            result = &mut close => panic!("{moment} was not held: {}", result.is_ok()),
            _ = gate.reached() => {}
        }
        wait_for_the_kill(root).await;
    }
    if matches!(moment, "write" | "unfinished-write") {
        // The daemon writes the playlist of a copy, not its producer. The
        // second one replaces it: the name is the old file's or the new one's.
        let output = v2::scratch::OutputKey::Playlist;
        let mut playlist = b"#EXTM3U\n".to_vec();
        let id = runtime
            .queue_scratch_publication_wait(
                &preparation,
                0,
                member,
                output,
                &mut playlist,
                deadline(),
            )
            .await
            .expect("first playlist");
        runtime
            .publish_scratch_output(&preparation, 0, member, id, deadline())
            .await
            .expect("first playlist on disk");
        replace_playlist(moment, root, &runtime, &preparation, member).await;
    }
    wait_in(moment, root, &runtime, &preparation, member, init).await;
}

/// A step of the daemon's own cleanup of the job.
fn retirement_gate(moment: &str, member: Uuid) -> Option<Gate> {
    let kind = match moment {
        "remove-files" => Kind::CleanupRemoveFile,
        "remove-directory" => Kind::CleanupRemoveChild,
        "close-handles" => Kind::CleanupCloseHandles,
        _ => return None,
    };
    Some(Gate::install_next(kind, member))
}

/// Put the file of a write in flight back to where it was just before the
/// rename.
fn unfinish(root: &Path, output: v2::scratch::OutputKey, io: Uuid) {
    let (child, name) = (output_directory(root), output.file_name());
    let unfinished = format!(".{name}.{io}.tmp");
    std::fs::rename(child.join(name), child.join(unfinished)).expect("its file");
}

/// Wait for the kill in the replacement of the playlist.
async fn replace_playlist(
    moment: &str,
    root: &Path,
    runtime: &Arc<NodeResourceRuntime>,
    preparation: &OwnedPreparation,
    member: Uuid,
) {
    let output = v2::scratch::OutputKey::Playlist;
    let mut payload = b"written at the kill".to_vec();
    let id = runtime
        .queue_scratch_publication_wait(preparation, 0, member, output, &mut payload, deadline())
        .await
        .expect("a write");
    let kind = if moment == "unfinished-write" {
        Kind::PublicationAcquired
    } else {
        Kind::Publication
    };
    let gate = Gate::install(kind, id);
    let mut write =
        Box::pin(runtime.publish_scratch_output(preparation, 0, member, id, deadline()));
    tokio::select! {
        result = &mut write => panic!("the write was not held: {result:?}"),
        _ = gate.reached() => {}
    }
    if moment == "unfinished-write" {
        let child = output_directory(root);
        let temporary = child.join(format!(".{}.{id}.tmp", output.file_name()));
        assert!(temporary.exists() && child.join(output.file_name()).exists());
    }
    wait_for_the_kill(root).await;
}

/// Start the named operation and wait for the kill before the journal has its
/// result. Its native work is done, because that is where the gate is.
async fn wait_in(
    moment: &str,
    root: &Path,
    runtime: &Arc<NodeResourceRuntime>,
    preparation: &OwnedPreparation,
    member: Uuid,
    init: u64,
) {
    match moment {
        "quiet" | "hidden-namespace" => wait_for_the_kill(root).await,
        "sync" => {
            let id = runtime
                .queue_scratch_sync_wait(
                    preparation,
                    0,
                    member,
                    &[v2::scratch::OutputKey::Init],
                    deadline(),
                )
                .await
                .expect("a sync");
            let gate = Gate::install(Kind::Sync, id);
            let mut sync =
                Box::pin(runtime.sync_scratch_outputs(preparation, 0, member, id, deadline()));
            tokio::select! {
                result = &mut sync => panic!("the sync was not held: {result:?}"),
                _ = gate.reached() => {}
            }
            wait_for_the_kill(root).await;
        }
        "reader" | "read" => {
            // One byte at a time, so that the reader stays open after a read.
            let reader = runtime
                .prepare_finite_reader(
                    preparation,
                    0,
                    member,
                    v2::scratch::OutputKey::Init,
                    0,
                    init,
                    1,
                    deadline(),
                )
                .await
                .expect("client reader");
            let first = reader.next_chunk(deadline()).await.expect("first byte");
            assert!(first.is_some());
            drop(first);
            if moment == "reader" {
                wait_for_the_kill(root).await;
            }
            let gate = Gate::install_next(Kind::ReaderRead, reader.fixture_lease_id());
            let mut read = Box::pin(reader.next_chunk(deadline()));
            tokio::select! {
                result = &mut read => panic!("the read was not held: {}", result.is_ok()),
                _ = gate.reached() => {}
            }
            wait_for_the_kill(root).await;
        }
        other => panic!("unknown moment {other}"),
    }
}

fn output_directory(root: &Path) -> PathBuf {
    std::fs::read_dir(root.join("renditions"))
        .expect("rendition root")
        .map(|entry| entry.expect("rendition").path())
        .find(|path| !path.ends_with("bystander"))
        .expect("the output directory")
}

/// Wait for the first file and stop the encoder, so that it is alive at the
/// kill but nothing is being written. Returns the length of the init file.
async fn quiet_with_output(preparation: &OwnedPreparation, member: Uuid) -> u64 {
    let mut quiet = (0, 0);
    let deadline = deadline();
    loop {
        assert!(Instant::now() < deadline, "the output never became quiet");
        tokio::time::sleep(Duration::from_millis(20)).await;
        let (init, asset) = {
            let bundle = preparation.state.lock().await;
            let fold = bundle.roles[0].bootstrap[&member]
                .fold()
                .expect("the output's journal state");
            let init = fold
                .files()
                .iter()
                .find(|file| {
                    file.published == Some(v2::scratch::OutputKey::Init) && !file.temporary
                })
                .map(|file| file.logical_len);
            (init, fold.state().asset)
        };
        let Some(init) = init else {
            continue;
        };
        signal_encoder(libc::SIGSTOP);
        if asset.totals.pending_jobs != 0 || asset.revision != quiet.0 {
            quiet = (asset.revision, 0);
            continue;
        }
        quiet.1 += 1;
        if quiet.1 >= 50 {
            return init;
        }
    }
}

/// The encoder is the only child of a daemon.
fn children(parent: u32) -> Vec<libc::pid_t> {
    let parent = parent.to_string();
    std::fs::read_dir("/proc")
        .expect("this namespace's processes")
        .filter_map(|process| {
            let name = process.expect("process entry").file_name();
            let pid = name.to_str()?.parse().ok()?;
            // The process can end while this looks at it.
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let (_, fields) = stat.rsplit_once(')')?;
            (fields.split_whitespace().nth(1)? == parent).then_some(pid)
        })
        .collect()
}

fn signal_encoder(signal: libc::c_int) {
    for pid in children(std::process::id()) {
        // SAFETY: a child of this process, which has not reaped it.
        unsafe { libc::kill(pid, signal) };
    }
}

async fn wait_for_the_kill(root: &Path) {
    std::fs::write(root.join("ready"), b"").expect("ready for the kill");
    std::future::pending::<()>().await;
}

/// A daemon that launches into another PID namespace than its own. The end of
/// that process would not follow from the daemon's, so it is not recorded.
async fn launch_elsewhere(root: &Path) {
    let delegated = contained().expect("a delegated cgroup");
    let (runtime, mut owner, _preparation, _) =
        original_software_fixture_selected(root, complete_output_plan(), Some(&delegated));
    // SAFETY: changes only where this one thread puts its next children.
    let unshared = crate::process::run_on_owner(|| unsafe { libc::unshare(libc::CLONE_NEWPID) });
    assert_eq!(unshared.expect("the launching thread"), 0);
    let error = owner
        .start(deadline())
        .await
        .expect_err("a process in another namespace");
    assert_eq!(
        error.into_io_error().to_string(),
        "original native root is not in the PID namespace of its daemon"
    );
    let ended = deadline();
    while leaves(&delegated) != 0 {
        assert!(Instant::now() < ended, "the process was not cleaned up");
        // As after any launch that failed once the process existed.
        let _ = owner.prepare_cancel(deadline()).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let recorded: i64 = journal(root)
        .query_row(
            "SELECT COUNT(*) FROM members WHERE identity_json LIKE '%creation_marker%'",
            [],
            |row| row.get(0),
        )
        .expect("the members");
    assert_eq!(recorded, 0, "the process is not in the journal");
    assert_ne!(row(root).0, "settled");
    assert_eq!(runtime.accounting().expect("held").unknown_held, 1);
}

/// This init outlives a daemon that is killed, and starts the next one in the
/// same PID namespace.
fn restart_in_place(root: &Path) -> ! {
    assert_eq!(std::process::id(), 1);
    let mut daemon = step(root, "encode").spawn().expect("first daemon");
    let deadline = deadline();
    while !root.join("ready").exists() {
        assert!(Instant::now() < deadline, "the daemon never became ready");
        assert!(daemon.try_wait().expect("daemon status").is_none());
        std::thread::sleep(Duration::from_millis(50));
    }
    daemon.kill().expect("kill the daemon alone");
    daemon.wait().expect("the first daemon's end");
    // Its encoder ends with it here, but nothing in the journal says so.
    // SAFETY: waits for the orphans that this init inherited.
    while unsafe { libc::waitpid(-1, std::ptr::null_mut(), 0) } > 0 {}
    let status = step(root, "hold:same-namespace")
        .status()
        .expect("next daemon");
    std::process::exit(status.code().unwrap_or(1));
}

fn reopen(root: &Path) -> NodeResourceRuntime {
    reopen_with(root, |_| {})
}

/// `edit` changes what the restarted daemon knows about itself.
fn reopen_with(root: &Path, edit: impl FnOnce(&mut OwnerIdentity)) -> NodeResourceRuntime {
    // The two fixtures name their nodes differently. A restart keeps the name.
    let (node, cluster): (String, String) = journal(root)
        .query_row(
            "SELECT node_id,cluster_id FROM owners ORDER BY rowid LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("the first daemon");
    let mut owner = daemon_owner(node, cluster);
    if let Ok(boot) = std::env::var(BOOT) {
        let BootIdentity::Known { value, .. } = &mut owner.os_boot else {
            panic!("Linux reports its boot id");
        };
        *value = boot.parse().expect("a boot id");
        if std::env::var_os(SAME_KERNEL).is_none() {
            backdate(&root.join("renditions"));
        }
    }
    edit(&mut owner);
    let mut runtime = NodeResourceRuntime::open_with_rendition_root(
        options(root, owner, InstallationContext::Existing),
        root.join("renditions"),
    )
    .expect("the restarted daemon opens");
    if let Some(delegated) = contained() {
        runtime
            .configure_finite_native_root(Some(delegated.clone()), None)
            .expect("native startup");
        assert!(runtime.has_finite_native_root());
        assert_eq!(leaves(&delegated), 0, "the ended daemon's cgroup is gone");
    }
    runtime
}

/// Everything below `directory` was last written long before this kernel started.
pub(in crate::adaptive_resources::runtime) fn backdate(directory: &Path) {
    for (path, ..) in listing(directory) {
        std::fs::File::open(path)
            .and_then(|file| file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1)))
            .expect("the time of the output");
    }
}

fn journal(root: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open_with_flags(
        root.join("resource-custody/obligations.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("custody journal")
}

/// The phase of the one obligation, and how many daemons adopted it.
fn row(root: &Path) -> (String, i64) {
    journal(root)
        .query_row(
            "SELECT phase,(SELECT COUNT(*) FROM recovered_r_holders) FROM obligations",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("one obligation")
}

/// Path, inode and length of everything below `directory`.
fn listing(directory: &Path) -> Vec<(PathBuf, u64, u64)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(directory).expect("output directory") {
        let entry = entry.expect("output entry");
        let metadata = entry.path().symlink_metadata().expect("output metadata");
        if metadata.is_dir() {
            found.push((entry.path(), metadata.ino(), 0));
            found.extend(listing(&entry.path()));
        } else {
            found.push((entry.path(), metadata.ino(), metadata.len()));
        }
    }
    found.sort();
    found
}

/// The daemon that wrote the output.
fn first_owner(root: &Path) -> Uuid {
    let owner: Vec<u8> = journal(root)
        .query_row("SELECT owner_id FROM obligations", [], |row| row.get(0))
        .expect("one obligation");
    Uuid::from_slice(&owner).expect("an owner")
}

async fn settle(root: &Path) {
    assert_eq!(
        std::process::id() == 1,
        std::env::var_os(RECORDED).is_none()
    );
    assert_ne!(row(root).0, "settled");
    let old = first_owner(root);
    let runtime = reopen(root);
    assert!(runtime.recovery().obligations.is_empty());
    runtime
        .finish_daemon_startup()
        .await
        .expect("startup recovery");
    let accounting = runtime.accounting().expect("recovered");
    // The restart gate counts exactly this number.
    assert_eq!(accounting.unknown_held, 0);
    assert_eq!(accounting.used, ResourceVector::default());
    assert!(runtime.previous_instance_settled(old));
    assert!(!runtime.has_unreconciled_custody());
    assert_eq!(row(root), ("settled".into(), 0));
    runtime.drain().expect("journal closed");
}

/// The removal fails after the first file, or the commit after the last one.
/// The daemon starts all the same and holds the job.
async fn failed_removal(root: &Path) {
    let commit = std::env::var(FAIL).expect("a failure") == "commit";
    let renditions = root.join("renditions");
    if !commit {
        mount(&renditions, &renditions, c"none", libc::MS_BIND);
    }
    let child = output_directory(root);
    let before = listing(&child);
    let old = first_owner(root);
    let runtime = reopen(root);
    runtime
        .finish_daemon_startup()
        .await
        .expect("a held job never stops the daemon");
    if commit {
        assert!(!child.exists(), "the removal was complete");
    } else {
        let left = listing(&child);
        assert_eq!(left.len() + 1, before.len(), "only the first file is gone");
        assert!(left.iter().all(|file| before.contains(file)));
    }
    let accounting = runtime.accounting().expect("restored");
    assert_eq!(accounting.unknown_held, 1);
    assert_ne!(accounting.used, ResourceVector::default());
    // As in `hold`: no attempt waits for an ended copy, so its attempt can
    // close. The copy still counts as unknown, which refuses a planned restart.
    assert_eq!(
        runtime.previous_instance_settled(old),
        child.ends_with("original-copy")
    );
    assert!(runtime.has_unreconciled_custody());
    assert!(runtime.protects_output_path(&child));
    let (phase, holders) = row(root);
    assert_ne!(phase, "settled");
    assert_eq!(holders, 0);
}

/// The host has rebooted since the job ran, so the kernel has another boot ID.
/// The job is charged for its files alone, and a new producer starts: the
/// ledger admits it and the journal prepares it.
async fn rebooted(root: &Path) {
    let child = output_directory(root);
    // This start may not remove output with a file that is not the job's.
    std::fs::write(child.join("foreign"), b"x").expect("foreign file");
    backdate(&root.join("renditions"));
    let before = (listing(&child), row(root));
    let runtime = reopen_with(root, |owner| {
        owner.os_boot = BootIdentity::Known {
            value: Uuid::new_v4(),
            provider: "linux_kernel_boot_id".into(),
            version: 1,
        };
    });
    runtime
        .finish_daemon_startup()
        .await
        .expect("a held job never stops the daemon");
    let files = ResourceVector {
        scratch_bytes: runtime.recovery().obligations[0].resources.scratch_bytes,
        ..ResourceVector::default()
    };
    assert_ne!(files, ResourceVector::default());
    let accounting = runtime.accounting().expect("restored");
    assert_eq!(accounting.used, files);
    assert_eq!(accounting.unknown_held, 1);
    assert_eq!(accounting.unknown_peak_producers, 0);
    assert!(runtime.has_unreconciled_custody());
    assert!(runtime.protects_output_path(&child));

    let one = ResourceVector {
        cpu_ns_per_second: 1,
        peak_memory_bytes: 1,
        handles: 3,
        processes: 1,
        ..ResourceVector::default()
    };
    runtime
        .update_capacity(1, Metric::Known(files.checked_add(one).expect("a sum")))
        .expect("observed bounds");
    let roles = [FamilyRoleDemand {
        role: FamilyRole::Video,
        demand: WorkloadDemand {
            resources: Metric::Known(one),
            limit_epoch: 1,
            trial: false,
        },
        retained: None,
    }];
    let producer = runtime
        .prepare_typed_families_claiming(
            &[FamilyDemand {
                identity: runtime.new_family().expect("a family"),
                roles: &roles,
            }],
            vec![TypedGraphPlan {
                attempt_id: None,
                members: vec![TypedMemberPlan::Legacy(PlannedMember {
                    member_id: Uuid::new_v4(),
                    kind: MemberKind::Root,
                    adapter: Adapter::ProcessRoot,
                    adapter_version: 1,
                    domain: "fixture-root".into(),
                    locator: "never-entered-root".into(),
                    recovery: RecoveryMethod::LiveOnly {
                        reason: "unentered preparation fixture".into(),
                    },
                    owned_by: None,
                    depends_on: Vec::new(),
                    maximum_cardinality: 1,
                    protected_paths: Vec::new(),
                })],
            }],
            Some(&[MemoryClaim::UnknownProducerPeak]),
            deadline(),
        )
        .expect("the ledger admits a new producer");
    runtime
        .resolve_preparation(&producer, deadline())
        .await
        .expect("the journal prepares it");
    let accounting = runtime.accounting().expect("one producer");
    assert_eq!(accounting.unknown_peak_producers, 1);
    runtime
        .cancel_preparation(&producer, deadline())
        .await
        .expect("cancelled");
    runtime
        .forget_preparation(producer)
        .await
        .expect("forgotten");
    assert_eq!(runtime.accounting().expect("restored").used, files);
    runtime.drain().expect("journal closed");
    let job: String = journal(root)
        .query_row(
            "SELECT phase FROM obligations ORDER BY rowid LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("the job");
    assert_eq!((listing(&child), (job, 0)), before);
}

/// The next start validates the whole history: the retirement and the
/// settlement, with the rules that an older release has too.
fn replay(root: &Path) {
    let runtime = reopen(root);
    assert!(runtime.recovery().obligations.is_empty());
    assert_eq!(runtime.accounting().expect("restored").held, 0);
    runtime.drain().expect("journal closed");
}

fn mount(source: &Path, target: &Path, kind: &std::ffi::CStr, flags: libc::c_ulong) {
    use std::os::unix::ffi::OsStrExt;
    let path = |path: &Path| std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    let (source, target) = (path(source), path(target));
    // SAFETY: NUL-terminated paths. The mount namespace is this container's.
    let result = unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            kind.as_ptr(),
            flags,
            std::ptr::null(),
        )
    };
    assert_eq!(result, 0, "mount: {}", std::io::Error::last_os_error());
}

fn copy_directory(from: &Path, to: &Path) {
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(to)
        .expect("replacement directory");
    for entry in std::fs::read_dir(from).expect("original files") {
        let entry = entry.expect("original file");
        std::fs::copy(entry.path(), to.join(entry.file_name())).expect("same bytes");
    }
}

/// `kind` says why this start may not touch the output.
async fn hold(root: &Path, kind: &str) {
    let renditions = root.join("renditions");
    let child = output_directory(root);
    match kind {
        "owner-not-init"
        | "no-witness"
        | "unobserved"
        | "same-namespace"
        | "same-kernel"
        | "boot-id-of-a-container"
        | "clocks-of-a-container" => {}
        // Another disk has the same inodes, or the disk is not mounted yet.
        "missing-directory" => {
            std::fs::rename(&child, root.join("original")).expect("original moved away");
        }
        "restarted-daemon-not-init" => assert_ne!(std::process::id(), 1),
        "replaced-directory" => {
            let original = root.join("original");
            std::fs::rename(&child, &original).expect("original moved away");
            // The files are the recorded ones. Only their directory is not.
            std::fs::create_dir(&child).expect("replacement directory");
            for entry in std::fs::read_dir(&original).expect("original files") {
                let entry = entry.expect("original file");
                std::fs::hard_link(entry.path(), child.join(entry.file_name()))
                    .expect("the recorded file");
            }
        }
        "replaced-root" => {
            let original = root.join("original-root");
            std::fs::rename(&renditions, &original).expect("original moved away");
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&renditions)
                .expect("replacement root");
            let name = child.file_name().expect("output name");
            std::fs::rename(original.join(name), &child).expect("the recorded directory");
        }
        "replaced-file" => {
            let file = std::fs::read_dir(&child)
                .expect("output files")
                .next()
                .expect("one output file")
                .expect("output file")
                .path();
            let kept = root.join("original");
            std::fs::create_dir(&kept).expect("its place");
            let kept = kept.join(file.file_name().expect("its name"));
            std::fs::rename(&file, &kept).expect("original moved away");
            std::fs::copy(&kept, &file).expect("same bytes");
        }
        "foreign-file" | "foreign-file-in-a-copy" => {
            std::fs::write(child.join("foreign"), b"x").expect("foreign file");
        }
        "other-disk" => {
            let original = root.join("original");
            copy_directory(&child, &original);
            mount(Path::new("tmpfs"), &renditions, c"tmpfs", 0);
            copy_directory(&original, &child);
        }
        "mounted-directory" => mount(&child, &child, c"none", libc::MS_BIND),
        other => panic!("unknown case {other}"),
    }
    let before = listing(&renditions);
    let runtime = reopen(root);
    let old = runtime.recovery().obligations[0].owner_id;
    runtime
        .finish_daemon_startup()
        .await
        .expect("a held job never stops the daemon");
    let accounting = runtime.accounting().expect("restored");
    assert_eq!(accounting.unknown_held, 1, "{kind}");
    assert_ne!(accounting.used, ResourceVector::default(), "{kind}");
    if matches!(
        kind,
        "same-kernel" | "boot-id-of-a-container" | "clocks-of-a-container"
    ) {
        // The encoder may still run, so no other producer may start beside it.
        assert_eq!(accounting.unknown_peak_producers, 1, "{kind}");
        assert_ne!(accounting.used.processes, 0, "{kind}");
    }
    // Planning rows and direct plays lose their charge by this alone.
    match kind {
        "boot-id-of-a-container" => assert!(!runtime.journal.previous_instance_exited(old)),
        "clocks-of-a-container" => assert!(runtime.journal.previous_instance_exited(old)),
        _ => {}
    }
    if kind == "foreign-file-in-a-copy" {
        // Its processes ended, whatever keeps its output here.
        assert_eq!(accounting.used.processes, 0);
        assert_eq!(accounting.used.cpu_ns_per_second, 0);
    }
    // An ended copy whose output stays is charged for it, and still refuses a
    // planned restart. But no attempt waits for it, so attempts can close.
    assert_eq!(
        runtime.previous_instance_settled(old),
        kind == "foreign-file-in-a-copy",
        "{kind}"
    );
    assert!(runtime.has_unreconciled_custody(), "{kind}");
    assert!(runtime.protects_output_path(&child), "{kind}");
    assert_eq!(listing(&renditions), before, "{kind}: nothing is removed");
    let (phase, holders) = row(root);
    assert_ne!(phase, "settled", "{kind}");
    assert_eq!(holders, 0, "{kind}: nothing is adopted");
}

/// Take back what [`hold`] did to the output. The next start then settles the
/// job, so nothing else kept it.
fn undo(root: &Path, kind: &str) {
    let renditions = root.join("renditions");
    // Only the directory of an encode is taken away.
    let child = if kind == "missing-directory" {
        renditions.join("original-finite")
    } else {
        output_directory(root)
    };
    let original = root.join("original");
    match kind {
        "same-kernel" | "boot-id-of-a-container" | "clocks-of-a-container" => {}
        "missing-directory" => {
            std::fs::rename(&original, root.join("renditions/original-finite"))
                .expect("the original");
        }
        "replaced-directory" => {
            std::fs::remove_dir_all(&child).expect("the replacement");
            std::fs::rename(&original, &child).expect("the original");
        }
        "replaced-root" => {
            let original = root.join("original-root");
            let name = child.file_name().expect("output name");
            std::fs::rename(&child, original.join(name)).expect("the output");
            std::fs::remove_dir(&renditions).expect("the replacement");
            std::fs::rename(&original, &renditions).expect("the original");
        }
        "replaced-file" => {
            let entry = std::fs::read_dir(&original).expect("the original").next();
            let file = entry.expect("one file").expect("its entry");
            std::fs::rename(file.path(), child.join(file.file_name())).expect("the original");
        }
        "foreign-file" | "foreign-file-in-a-copy" => {
            std::fs::remove_file(child.join("foreign")).expect("the foreign file");
        }
        // These ended with the container that was refused.
        "restarted-daemon-not-init" | "other-disk" | "mounted-directory" => {}
        other => panic!("{other} cannot be taken back"),
    }
}

/// Run `writer` in a container until its output is on disk, then kill it.
fn killed_container(writer: &str) -> (tempfile::TempDir, Container) {
    let root = installation();
    let container = kill_with_output(root.path(), spawn(&mut step(root.path(), writer)));
    // The container keeps its namespace token from being reused.
    (root, container)
}

fn installation() -> tempfile::TempDir {
    let parent =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/container-restart-fixtures");
    std::fs::create_dir_all(&parent).expect("fixture parent");
    tempfile::tempdir_in(parent.canonicalize().expect("canonical parent")).expect("installation")
}

fn kill_with_output(root: &Path, mut container: Container) -> Container {
    container.kill_when(&root.join("ready"));
    add_bystander(root);
    container
}

fn add_bystander(root: &Path) {
    let bystander = root.join("renditions/bystander");
    std::fs::create_dir(&bystander).expect("another job's directory");
    std::fs::write(bystander.join("init.mp4"), b"not ours").expect("another job's file");
}

/// Start the daemon again and kill it at `moment` of its removal.
fn restart_and_kill(root: &Path, moment: &str) {
    let ready = root.join("ready");
    std::fs::remove_file(&ready).expect("the previous kill");
    spawn(step(root, "settle").env(STOP, moment)).kill_when(&ready);
    let (phase, holders) = row(root);
    assert_ne!(phase, "settled", "{moment}");
    assert_eq!(holders, 0, "{moment}");
}

fn restart(root: &Path, name: &str) {
    let status = spawn(&mut step(root, name)).wait();
    assert!(status.success(), "{name}: the restarted daemon failed");
}

#[test]
#[ignore = "needs a PID and mount namespace; run by make container-restart-check"]
fn output_of_a_killed_container_is_removed_and_its_charge_returned() {
    for writer in ["encode", "copy+read"] {
        let (root, _first) = killed_container(writer);
        let renditions = root.path().join("renditions");
        let bystander = listing(&renditions.join("bystander"));
        assert!(
            listing(&renditions).len() > bystander.len() + 2,
            "{writer}: the kill left files on disk"
        );
        restart(root.path(), "settle");
        assert_eq!(listing(&renditions.join("bystander")), bystander);
        assert_eq!(
            std::fs::read_dir(&renditions).expect("root").count(),
            1,
            "{writer}: only the other job's directory is left"
        );
        restart(root.path(), "replay");
    }
}

/// The daemon was in the named operation, whose result the journal lacks.
#[test]
#[ignore = "needs a PID and mount namespace; run by make container-restart-check"]
fn output_that_was_in_use_at_the_kill_is_removed_too() {
    for writer in [
        "encode+write",
        "encode+unfinished-write",
        "encode+sync",
        "encode+reader",
        "encode+read",
        "copy+quiet",
        "copy+write",
        "copy+unfinished-write",
        "copy+sync",
        "copy+reader",
    ] {
        let (root, _first) = killed_container(writer);
        restart(root.path(), "settle");
        only_the_bystander_is_left(root.path(), writer);
        restart(root.path(), "replay");
    }
}

/// The daemon was already removing the output when it was killed.
#[test]
#[ignore = "needs a PID and mount namespace; run by make container-restart-check"]
fn a_removal_that_was_in_flight_at_the_kill_is_finished() {
    for writer in ["encode", "copy"] {
        for moment in ["remove-files", "remove-directory", "close-handles"] {
            let (root, _first) = killed_container(&format!("{writer}+{moment}"));
            restart(root.path(), "settle");
            only_the_bystander_is_left(root.path(), moment);
            restart(root.path(), "replay");
        }
    }
}

fn only_the_bystander_is_left(root: &Path, case: &str) {
    let left = listing(&root.join("renditions"));
    assert_eq!(left.len(), 2, "{case}: {left:?}");
    assert!(left
        .iter()
        .all(|(path, ..)| path.strip_prefix(root.join("renditions/bystander")).is_ok()));
}

/// `written` is before the first file, when the transaction has all its rows,
/// `unlinked` after that file and `removed` before the commit.
#[test]
#[ignore = "needs a PID and mount namespace; run by make container-restart-check"]
fn a_second_kill_during_the_removal_is_finished_by_the_next_start() {
    for writer in [
        "encode",
        "encode+unfinished-write",
        "copy+read",
        "copy+unfinished-write",
    ] {
        let (root, _first) = killed_container(writer);
        for moment in ["written", "unlinked", "removed"] {
            restart_and_kill(root.path(), moment);
        }
        restart(root.path(), "settle");
        restart(root.path(), "replay");
    }
}

/// A copy counts without its processes from the first start on. A kill during
/// the removal does not charge them again.
#[test]
#[ignore = "needs a PID and mount namespace; run by make container-restart-check"]
fn a_copy_that_stays_held_keeps_its_reduced_charge_after_a_second_kill() {
    let (root, _first) = killed_container("copy+read");
    restart_and_kill(root.path(), "unlinked");
    restart(root.path(), "hold:foreign-file-in-a-copy");
}

#[test]
#[ignore = "needs a PID and mount namespace; run by make container-restart-check"]
fn a_removal_or_commit_that_fails_holds_the_job_until_the_next_start() {
    for (writer, failure) in [
        ("encode+write", "removal"),
        ("copy+write", "removal"),
        ("encode+write", "commit"),
        ("copy+read", "commit"),
    ] {
        let (root, _first) = killed_container(writer);
        let status = spawn(step(root.path(), "failed-removal").env(FAIL, failure)).wait();
        assert!(status.success(), "{writer}: {failure} stopped the daemon");
        restart(root.path(), "settle");
        only_the_bystander_is_left(root.path(), writer);
        restart(root.path(), "replay");
    }
}

#[test]
#[ignore = "needs a PID and mount namespace; run by make container-restart-check"]
fn an_unproven_end_or_another_identity_keeps_the_output_and_its_charge() {
    for (writer, restarted) in [
        ("shim:encode", "hold:owner-not-init"),
        ("encode", "shim:hold:restarted-daemon-not-init"),
        ("encode", "hold:replaced-directory"),
        ("encode", "hold:replaced-root"),
        ("encode", "hold:replaced-file"),
        ("encode", "hold:foreign-file"),
        ("encode+write", "hold:foreign-file"),
        ("encode", "hold:other-disk"),
        ("encode", "hold:mounted-directory"),
    ] {
        let (root, _first) = killed_container(writer);
        restart(root.path(), restarted);
        let (_, kind) = restarted.rsplit_once(':').expect("a held case");
        if kind != "owner-not-init" {
            undo(root.path(), kind);
            restart(root.path(), "settle");
            only_the_bystander_is_left(root.path(), kind);
        }
    }
}

/// The delegated cgroup, or the reason why this host cannot run these tests.
#[cfg(target_arch = "x86_64")]
fn delegated() -> PathBuf {
    let delegated = PathBuf::from(std::env::var_os("PLURX_TEST_FINITE_NATIVE_ROOT").expect(
        "PLURX_TEST_FINITE_NATIVE_ROOT has to name a delegated cgroup v2 directory with finite \
         memory.max and pids.max and with both controllers enabled for its children",
    ));
    crate::process::contained_launch::finite_native_startup_available()
        .expect("this host contains native processes");
    crate::process::containment::NativeDomainRoot::probe_finite_startup(&delegated)
        .expect("a usable delegated cgroup");
    assert_eq!(leaves(&delegated), 0, "no other user of the cgroup");
    delegated
}

#[cfg(target_arch = "x86_64")]
fn restart_contained(root: &Path, delegated: &Path, name: &str) {
    let status = spawn_unprivileged(step(root, name).env(CONTAINED, delegated), false).wait();
    assert!(status.success(), "{name}: the restarted daemon failed");
}

#[cfg(target_arch = "x86_64")]
fn killed_contained(writer: &str, delegated: &Path) -> (tempfile::TempDir, Container) {
    let root = installation();
    let container = spawn_unprivileged(step(root.path(), writer).env(CONTAINED, delegated), false);
    let container = kill_with_output(root.path(), container);
    (root, container)
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "needs a PID and mount namespace and a delegated cgroup; run by make container-restart-check"]
fn output_of_a_killed_contained_job_is_removed_and_its_charge_returned() {
    let delegated = delegated();
    for writer in [
        "encode",
        "encode+write",
        "encode+reader",
        "encode+hidden-namespace",
        "indexed",
        "indexed+write",
        "copy",
        "copy+write",
        "copy+read",
    ] {
        let (root, _first) = killed_contained(writer, &delegated);
        assert_eq!(leaves(&delegated), 1, "{writer}: it ran in its own cgroup");
        restart_contained(root.path(), &delegated, "settle");
        only_the_bystander_is_left(root.path(), writer);
        restart_contained(root.path(), &delegated, "replay");
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "needs a PID and mount namespace and a delegated cgroup; run by make container-restart-check"]
fn a_contained_job_without_a_proof_of_its_end_stays_held() {
    let delegated = delegated();
    for (writer, restarted) in [
        ("shim:encode", "hold:owner-not-init"),
        ("encode", "shim:hold:restarted-daemon-not-init"),
        ("copy+unobserved", "hold:unobserved"),
    ] {
        let (root, _first) = killed_contained(writer, &delegated);
        restart_contained(root.path(), &delegated, restarted);
    }
    let root = installation();
    restart_contained(root.path(), &delegated, "restart-in-place");
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "needs a PID and mount namespace and a delegated cgroup; run by make container-restart-check"]
fn a_contained_process_in_another_pid_namespace_is_never_recorded() {
    let delegated = delegated();
    let root = installation();
    let mut daemon = step(root.path(), "launch-elsewhere");
    let status = spawn_unprivileged(daemon.env(CONTAINED, &delegated), true).wait();
    assert!(status.success());
}

/// A daemon in the namespaces of the test.
struct Daemon(std::process::Child);

impl Daemon {
    fn start(command: &mut Command) -> Self {
        Self(command.env(RECORDED, "1").spawn().expect("a daemon"))
    }

    /// Kill the daemon and its encoder once it has written `ready`.
    fn kill_when(mut self, ready: &Path) {
        let deadline = Instant::now() + Duration::from_secs(180);
        while !ready.exists() {
            let status = self.0.try_wait().expect("daemon status");
            assert!(status.is_none(), "it ended before it was ready: {status:?}");
            assert!(Instant::now() < deadline, "it never became ready");
            std::thread::sleep(Duration::from_millis(50));
        }
        self.end();
    }

    /// The daemon must not see the end of its encoder, so it is stopped first.
    fn end(&mut self) {
        let pid = libc::pid_t::try_from(self.0.id()).expect("a PID");
        let mut status = 0;
        // SAFETY: an own child that has not been reaped. WUNTRACED does not
        // reap a stopped one.
        unsafe {
            libc::kill(pid, libc::SIGSTOP);
            libc::waitpid(pid, &mut status, libc::WUNTRACED);
        }
        if libc::WIFSTOPPED(status) {
            for encoder in children(self.0.id()) {
                // SAFETY: its parent is stopped and cannot reap it, so the PID
                // is not reused.
                unsafe { libc::kill(encoder, libc::SIGKILL) };
            }
            self.0.kill().expect("kill the daemon");
            self.0.wait().expect("the daemon's end");
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            self.end();
        }
    }
}

/// What the journal says about the end of the first daemon.
#[derive(Clone, Copy, PartialEq)]
pub(in crate::adaptive_resources::runtime) enum Recorded {
    /// It was the init of a container, and a later container has started.
    ContainerEnded,
    /// The same, but it was not the init.
    NotInit,
    /// It was the init, but no later container has started.
    NoWitness,
    /// It ended in a namespace that goes on, as it did here.
    DaemonAlone,
    /// As `ContainerEnded`, but this container got the numbers of the ended one.
    NumbersAgain,
}

/// Run `writer` until its output is on disk, kill it, and record its end.
fn killed_daemon(writer: &str, end: Recorded) -> tempfile::TempDir {
    let root = installation();
    let daemon = Daemon::start(&mut step(root.path(), writer));
    daemon.kill_when(&root.path().join("ready"));
    add_bystander(root.path());
    if end != Recorded::DaemonAlone {
        record(root.path(), end);
    }
    root
}

/// Replace the facts that only a real container has: the daemon's PID and the
/// token of its namespace. Everything else is as the daemon wrote it.
pub(in crate::adaptive_resources::runtime) fn record(root: &Path, end: Recorded) {
    let mut witness = {
        let journal = rusqlite::Connection::open(root.join("resource-custody/obligations.sqlite3"))
            .expect("custody journal");
        let (node, cluster): (String, String) = journal
            .query_row("SELECT node_id,cluster_id FROM owners", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .expect("one daemon");
        // It has this test's boot and namespace, like the killed daemon.
        let witness = daemon_owner(node, cluster);
        let token = witness.platform_domain.namespace.clone();
        let token = format!("\"{}\"", token.expect("a namespace token"));
        let renumbered = [
            ("obligations", "manifest_json"),
            ("members", "identity_json"),
            ("owners", "platform_domain_json"),
        ];
        for (table, column) in renumbered
            .into_iter()
            .filter(|_| end != Recorded::NumbersAgain)
        {
            let changed = journal
                .execute(
                    &format!(
                        "UPDATE {table} SET {column}=replace({column},?1,'\"7:1\"')
                         WHERE instr({column},?1)"
                    ),
                    [&token],
                )
                .expect("the namespace of the ended container");
            assert_ne!(changed, 0, "{table} names the namespace");
        }
        if end != Recorded::NotInit {
            let changed = journal
                .execute(
                    "UPDATE owners SET daemon_process_json=
                     json_set(daemon_process_json,'$.pid',1)",
                    [],
                )
                .expect("the PID of the init");
            assert_eq!(changed, 1);
        }
        witness
    };
    if end == Recorded::NoWitness {
        return;
    }
    // This test started before the daemon that it killed.
    witness.owner_id = Uuid::new_v4();
    witness.daemon_process.pid = 1;
    witness.daemon_process.creation_marker = Some(u64::MAX >> 1);
    witness.platform_domain.namespace = Some("7:2".into());
    let options = options(root, witness, InstallationContext::Existing);
    let (journal, _) =
        crate::resource_custody::CustodyJournal::open(options).expect("the later container");
    journal.drain().expect("journal closed");
    let held: i64 = self::journal(root)
        .query_row(
            "SELECT COUNT(*) FROM obligations WHERE phase!='settled'",
            [],
            |row| row.get(0),
        )
        .expect("the rows");
    assert_eq!(held, 1, "it is no proof for itself");
}

fn restart_here(command: &mut Command) {
    let status = command.env(RECORDED, "1").status().expect("next daemon");
    assert!(status.success(), "{command:?}: the restarted daemon failed");
}

fn settles_here(root: &Path, case: &str) {
    restart_here(&mut step(root, "settle"));
    only_the_bystander_is_left(root, case);
    restart_here(&mut step(root, "replay"));
}

#[test]
fn recorded_container_end_removes_the_output_and_returns_its_charge() {
    for writer in [
        "encode",
        "encode+write",
        "encode+unfinished-write",
        "encode+sync",
        "encode+reader",
        "encode+read",
    ] {
        let root = killed_daemon(writer, Recorded::ContainerEnded);
        settles_here(root.path(), writer);
    }
}

#[test]
fn recorded_container_end_removes_the_output_of_a_rolling_copy() {
    for writer in [
        "copy",
        "copy+write",
        "copy+unfinished-write",
        "copy+sync",
        "copy+reader",
        "copy+read",
    ] {
        let root = killed_daemon(writer, Recorded::ContainerEnded);
        settles_here(root.path(), writer);
    }
}

/// The journal binds an indexed copy to the digest of its command and not to
/// its rendition. Without the end of a whole namespace it stays held.
#[test]
fn recorded_container_end_removes_the_output_of_an_indexed_copy() {
    for writer in ["indexed", "indexed+write"] {
        let root = killed_daemon(writer, Recorded::ContainerEnded);
        let child = output_directory(root.path());
        assert!(child.to_string_lossy().ends_with(INDEXED_OUTPUT_SUFFIX));
        let on_disk: Vec<_> = listing(&child).into_iter().map(|(path, ..)| path).collect();
        let all = ["identity.json", "init.mp4", "seg00000.m4s"].map(|name| child.join(name));
        assert_eq!(on_disk, all, "{writer}: its init and its segment");
        settles_here(root.path(), writer);
    }
    for (end, kind) in [
        (Recorded::NotInit, "owner-not-init"),
        (Recorded::NoWitness, "no-witness"),
        (Recorded::DaemonAlone, "same-namespace"),
    ] {
        let root = killed_daemon("indexed", end);
        restart_here(&mut step(root.path(), &format!("hold:{kind}")));
    }
}

#[test]
fn recorded_container_end_finishes_a_removal_that_was_in_flight() {
    for writer in ["encode", "copy"] {
        for moment in ["remove-files", "remove-directory", "close-handles"] {
            let root = killed_daemon(&format!("{writer}+{moment}"), Recorded::ContainerEnded);
            settles_here(root.path(), &format!("{writer}: {moment}"));
        }
    }
}

#[test]
fn recorded_container_end_survives_a_failed_commit_and_a_second_kill() {
    let root = killed_daemon("encode+write", Recorded::ContainerEnded);
    restart_here(step(root.path(), "failed-removal").env(FAIL, "commit"));
    settles_here(root.path(), "failed commit");

    let root = killed_daemon("copy+read", Recorded::ContainerEnded);
    let ready = root.path().join("ready");
    std::fs::remove_file(&ready).expect("the first kill");
    Daemon::start(step(root.path(), "settle").env(STOP, "unlinked")).kill_when(&ready);
    assert_ne!(row(root.path()).0, "settled");
    settles_here(root.path(), "second kill");
}

#[test]
fn recorded_container_end_keeps_output_that_is_not_the_recorded_one() {
    for (writer, kind) in [
        ("encode", "replaced-directory"),
        ("encode", "replaced-root"),
        ("encode", "replaced-file"),
        ("encode+write", "foreign-file"),
        ("copy+read", "foreign-file-in-a-copy"),
    ] {
        let root = killed_daemon(writer, Recorded::ContainerEnded);
        restart_here(&mut step(root.path(), &format!("hold:{kind}")));
        undo(root.path(), kind);
        settles_here(root.path(), kind);
    }
}

#[test]
fn recorded_end_that_proves_nothing_keeps_the_output() {
    for (end, kind) in [
        (Recorded::NotInit, "owner-not-init"),
        (Recorded::NoWitness, "no-witness"),
    ] {
        let root = killed_daemon("encode", end);
        restart_here(&mut step(root.path(), &format!("hold:{kind}")));
    }
}

/// The machine lost its power while a daemon worked. Nothing but the next boot
/// is needed: the daemon was no container's init, and no other has started.
#[test]
fn a_reboot_removes_the_output_and_returns_its_charge() {
    let boot = Uuid::new_v4().to_string();
    for writer in [
        "encode",
        "encode+unfinished-write",
        "encode+read",
        "encode+remove-files",
        "copy",
        "copy+unfinished-write",
        "copy+read",
        "indexed",
        "indexed+write",
    ] {
        let root = killed_daemon(writer, Recorded::DaemonAlone);
        restart_here(step(root.path(), "settle").env(BOOT, &boot));
        only_the_bystander_is_left(root.path(), writer);
        restart_here(step(root.path(), "replay").env(BOOT, &boot));
    }
}

/// The kernel numbers disks in the order in which it finds them.
#[test]
fn a_reboot_that_gave_the_disk_another_number_removes_the_output() {
    for writer in ["encode", "encode+unfinished-write", "copy"] {
        let root = killed_daemon(writer, Recorded::DaemonAlone);
        renumber_disk(root.path());
        let boot = Uuid::new_v4().to_string();
        restart_here(step(root.path(), "settle").env(BOOT, &boot));
        only_the_bystander_is_left(root.path(), writer);
        restart_here(step(root.path(), "replay").env(BOOT, &boot));
    }
}

/// The journal of a daemon that found the disk of the output under another
/// number than this kernel gives it.
fn renumber_disk(root: &Path) {
    let journal = rusqlite::Connection::open(root.join("resource-custody/obligations.sqlite3"))
        .expect("custody journal");
    let known = "\"device\":{\"state\":\"known\",\"value\":";
    let device: String = journal
        .query_row(
            "SELECT rest FROM (SELECT substr(identity_json,instr(identity_json,?1)+length(?1)) rest
             FROM members WHERE instr(identity_json,'configured_parent_v1')
             AND instr(identity_json,?1))",
            [known],
            |row| row.get(0),
        )
        .expect("the disk of the output");
    let device = device.split_once('}').expect("its number").0;
    let device: u64 = device.parse().expect("a number");
    for (table, column) in [("operations", "result_json"), ("members", "identity_json")] {
        let changed = journal
            .execute(
                &format!(
                    "UPDATE {table} SET {column}=replace({column},?1,?2) WHERE instr({column},?1)"
                ),
                [device, device + 1].map(|device| format!("{known}{device}}}")),
            )
            .expect("another number");
        assert_ne!(changed, 0, "{table} names the disk");
    }
}

#[test]
fn a_reboot_keeps_output_that_is_not_the_recorded_one() {
    let boot = Uuid::new_v4().to_string();
    for (writer, kind) in [
        ("encode", "replaced-directory"),
        ("encode", "replaced-root"),
        ("encode", "missing-directory"),
        ("encode", "same-kernel"),
        ("encode+write", "same-kernel"),
        ("indexed", "replaced-file"),
        ("indexed", "same-kernel"),
        ("encode+write", "foreign-file"),
    ] {
        let root = killed_daemon(writer, Recorded::DaemonAlone);
        let mut held = step(root.path(), &format!("hold:{kind}"));
        if kind == "same-kernel" {
            held.env(SAME_KERNEL, "1");
        }
        restart_here(held.env(BOOT, &boot));
        undo(root.path(), kind);
        restart_here(step(root.path(), "settle").env(BOOT, &boot));
        only_the_bystander_is_left(root.path(), kind);
    }
}

/// Everything else about the output says that its boot has ended.
#[test]
fn a_start_that_cannot_tell_a_reboot_keeps_the_output() {
    let boot = Uuid::new_v4().to_string();
    for (kind, fact, value) in [
        (
            "boot-id-of-a-container",
            BOOT_ID_MOUNT,
            "91 24 0:49 /boot-id /proc/sys/kernel/random/boot_id ro - tmpfs tmpfs rw",
        ),
        ("clocks-of-a-container", TIME_NAMESPACE, "4026532800"),
    ] {
        let root = killed_daemon("encode", Recorded::DaemonAlone);
        let mut held = step(root.path(), &format!("hold:{kind}"));
        restart_here(held.env(BOOT, &boot).env(fact, value));
        undo(root.path(), kind);
        restart_here(step(root.path(), "settle").env(BOOT, &boot));
        only_the_bystander_is_left(root.path(), kind);
    }
}

/// The launch was armed and no process recorded, on this boot or an earlier.
#[test]
fn a_reboot_does_not_settle_a_job_whose_process_was_never_recorded() {
    let root = killed_daemon("copy+unobserved", Recorded::DaemonAlone);
    let boot = Uuid::new_v4().to_string();
    restart_here(step(root.path(), "hold:unobserved").env(BOOT, &boot));
}

/// The files are older than this kernel, but one is not the job's, so the start
/// may not remove them. A start after a second reboot finds the same job and admits a producer too.
#[test]
fn recorded_reboot_leaves_the_output_charged_and_admits_a_new_producer() {
    for writer in ["encode", "encode+write", "copy", "copy+read", "indexed"] {
        let root = killed_daemon(writer, Recorded::DaemonAlone);
        for _ in 0..2 {
            restart_here(&mut step(root.path(), "rebooted"));
        }
    }
}
