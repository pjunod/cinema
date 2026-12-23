//! A software encode or a rolling copy whose container is killed while its
//! output is on disk. Each daemon here is a separate process in a real PID and
//! mount namespace, so every proof compares facts that the kernel supplied.
//!
//! The contained jobs run in a cgroup of their own. They need a delegated
//! cgroup that no other test uses at the same time, and a user other than root.
use super::*;
use crate::adaptive_resources::runtime::finite_vod::{
    cleanup_tests::original_software_fixture_selected, SoftwareVodEvent,
};
use crate::adaptive_resources::runtime::operations::{
    finite_retirement_reader_tests::complete_output_plan,
    native_result_fixture::{Gate, Kind},
};
use crate::adaptive_resources::runtime::{daemon_owner, tests::options};
use crate::pid_namespace_fixture::{spawn, spawn_unprivileged, Container};
use crate::resource_custody::InstallationContext;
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
                writer if writer.starts_with("encode") => encode(&root, moment(writer)).await,
                writer if writer.starts_with("copy") => copy(&root, moment(writer)).await,
                "settle" => settle(&root).await,
                "replay" => replay(&root),
                "failed-removal" => failed_removal(&root).await,
                "launch-elsewhere" => launch_elsewhere(&root).await,
                held => hold(&root, held.strip_prefix("hold:").expect("a known step")).await,
            }
        });
}

/// What the daemon is doing at its kill: `encode+write` is in a write.
fn moment(writer: &str) -> &str {
    writer.split_once('+').map_or("quiet", |(_, moment)| moment)
}

async fn encode(root: &Path, moment: &str) {
    let (runtime, mut owner, preparation, member) =
        original_software_fixture_selected(root, complete_output_plan(), contained().as_deref());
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
            Some(SoftwareVodEvent::Initialized(_)) => break,
            Some(_) => {}
            None => panic!("the encode ended without output"),
        }
    }
    let init = quiet_with_output(&preparation, member).await;
    if let Some(gate) = retirement_gate(moment, member) {
        signal_other_processes(libc::SIGCONT);
        let mut close = Box::pin(owner.prepare_cancel(deadline()));
        tokio::select! {
            result = &mut close => panic!("{moment} was not held: {}", result.is_ok()),
            _ = gate.reached() => {}
        }
        wait_for_the_kill(root).await;
    }
    // Nothing of the encoder itself has this name.
    let output = v2::scratch::OutputKey::IdentityMetadata;
    wait_in(moment, root, &runtime, &preparation, member, init, output).await;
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
        signal_other_processes(libc::SIGCONT);
        let mut close = Box::pin(owner.prepare_retirement(true, deadline()));
        tokio::select! {
            result = &mut close => panic!("{moment} was not held: {}", result.is_ok()),
            _ = gate.reached() => {}
        }
        wait_for_the_kill(root).await;
    }
    let output = v2::scratch::OutputKey::Playlist;
    if matches!(moment, "write" | "unfinished-write") {
        // The second one replaces it, which puts two files under one name.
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
    }
    wait_in(moment, root, &runtime, &preparation, member, init, output).await;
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

/// Start the named operation and wait for the kill before the journal has its
/// result. Its native work is done, because that is where the gate is.
async fn wait_in(
    moment: &str,
    root: &Path,
    runtime: &Arc<NodeResourceRuntime>,
    preparation: &OwnedPreparation,
    member: Uuid,
    init: u64,
    output: v2::scratch::OutputKey,
) {
    match moment {
        "quiet" | "hidden-namespace" => wait_for_the_kill(root).await,
        "write" | "unfinished-write" => {
            let child = output_directory(root);
            let name = output.file_name();
            let old = root.join("old-output");
            let replaces = child.join(&name).exists();
            if replaces {
                std::fs::hard_link(child.join(&name), &old).expect("the replaced file");
            }
            let mut payload = b"written at the kill".to_vec();
            let id = runtime
                .queue_scratch_publication_wait(
                    preparation,
                    0,
                    member,
                    output,
                    &mut payload,
                    deadline(),
                )
                .await
                .expect("a write");
            let gate = Gate::install(Kind::Publication, id);
            let mut write =
                Box::pin(runtime.publish_scratch_output(preparation, 0, member, id, deadline()));
            tokio::select! {
                result = &mut write => panic!("the write was not held: {result:?}"),
                _ = gate.reached() => {}
            }
            if moment == "unfinished-write" {
                // Back to where the disk was just before the rename.
                let unfinished = format!(".{name}.{id}.tmp");
                std::fs::rename(child.join(&name), child.join(unfinished)).expect("its file");
                if replaces {
                    std::fs::rename(&old, child.join(&name)).expect("the replaced file");
                }
            }
            wait_for_the_kill(root).await;
        }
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
        signal_other_processes(libc::SIGSTOP);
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

/// Everything in this container but the daemon and its init is the encoder.
fn signal_other_processes(signal: libc::c_int) {
    for process in std::fs::read_dir("/proc").expect("this container's processes") {
        let name = process.expect("process entry").file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|pid| pid.parse::<libc::pid_t>().ok())
        else {
            continue;
        };
        if pid != 1 && pid.unsigned_abs() != std::process::id() {
            // SAFETY: a process of this container, which the test started.
            unsafe { libc::kill(pid, signal) };
        }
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
    // The two fixtures name their nodes differently. A restart keeps the name.
    let (node, cluster): (String, String) = journal(root)
        .query_row(
            "SELECT node_id,cluster_id FROM owners ORDER BY rowid LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("the first daemon");
    let mut runtime = NodeResourceRuntime::open_with_rendition_root(
        options(
            root,
            daemon_owner(node, cluster),
            InstallationContext::Existing,
        ),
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
    assert_eq!(std::process::id(), 1);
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
    assert!(!runtime.previous_instance_settled(old));
    assert!(runtime.has_unreconciled_custody());
    assert!(runtime.protects_output_path(&child));
    let (phase, holders) = row(root);
    assert_ne!(phase, "settled");
    assert_eq!(holders, 0);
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
        "owner-not-init" | "unobserved" | "same-namespace" => {}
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
            let kept = root.join("original-file");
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
    if kind == "foreign-file-in-a-copy" {
        // Its processes ended, whatever keeps its output here.
        assert_eq!(accounting.used.processes, 0);
        assert_eq!(accounting.used.cpu_ns_per_second, 0);
    }
    assert!(!runtime.previous_instance_settled(old), "{kind}");
    assert!(runtime.has_unreconciled_custody(), "{kind}");
    assert!(runtime.protects_output_path(&child), "{kind}");
    assert_eq!(listing(&renditions), before, "{kind}: nothing is removed");
    let (phase, holders) = row(root);
    assert_ne!(phase, "settled", "{kind}");
    assert_eq!(holders, 0, "{kind}: nothing is adopted");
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
    let bystander = root.join("renditions/bystander");
    std::fs::create_dir(&bystander).expect("another job's directory");
    std::fs::write(bystander.join("init.mp4"), b"not ours").expect("another job's file");
    container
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
fn a_copy_that_stays_held_keeps_its_reduced_charge_after_a_second_kill() {
    let (root, _first) = killed_container("copy+read");
    restart_and_kill(root.path(), "unlinked");
    restart(root.path(), "hold:foreign-file-in-a-copy");
}

#[test]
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
#[ignore = "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg"]
fn output_of_a_killed_contained_job_is_removed_and_its_charge_returned() {
    let delegated = delegated();
    for writer in [
        "encode",
        "encode+write",
        "encode+reader",
        "encode+hidden-namespace",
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
#[ignore = "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg"]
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
#[ignore = "requires isolated finite delegated cgroup v2, clone3, Landlock ABI6 and native FFmpeg"]
fn a_contained_process_in_another_pid_namespace_is_never_recorded() {
    let delegated = delegated();
    let root = installation();
    let mut daemon = step(root.path(), "launch-elsewhere");
    let status = spawn_unprivileged(daemon.env(CONTAINED, &delegated), true).wait();
    assert!(status.success());
}
