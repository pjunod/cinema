//! Manual Linux lifecycle witness for the official raw libtest process.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

const ITERATIONS: usize = 6;

#[derive(Debug)]
struct Fds {
    total: usize,
    fixture_files: usize,
    fixture_sockets: usize,
}

fn snapshot(root: &Path, ports: &BTreeSet<u16>) -> Fds {
    let fixture_inodes = fs::read_to_string("/proc/self/net/tcp")
        .expect("read IPv4 loopback socket inventory")
        .lines()
        .skip(1)
        .filter_map(|line| {
            let columns = line.split_whitespace().collect::<Vec<_>>();
            let local = columns.get(1)?;
            let (address, port) = local.split_once(':')?;
            let port = u16::from_str_radix(port, 16).ok()?;
            if address != "0100007F" || !ports.contains(&port) {
                return None;
            }
            Some(columns.get(9)?.to_string())
        })
        .collect::<BTreeSet<_>>();
    let entries = fs::read_dir("/proc/self/fd")
        .expect("read native process descriptors")
        .map(|entry| entry.expect("list descriptor").path())
        .collect::<Vec<_>>();

    let mut totals = Fds {
        total: 0,
        fixture_files: 0,
        fixture_sockets: 0,
    };
    for link in entries {
        let target = match fs::read_link(link) {
            Ok(target) => target,
            // The procfs inventory briefly owns its own directory descriptor.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => panic!("read descriptor link: {error}"),
        };
        totals.total += 1;
        if target.starts_with(root) {
            totals.fixture_files += 1;
        } else if target.to_str().is_some_and(|value| {
            value
                .strip_prefix("socket:[")
                .and_then(|inode| inode.strip_suffix(']'))
                .is_some_and(|inode| fixture_inodes.contains(inode))
        }) {
            totals.fixture_sockets += 1;
        }
    }
    totals
}

fn report(phase: &str, iteration: usize, root: &Path, ports: &BTreeSet<u16>) {
    let Fds {
        total,
        fixture_files,
        fixture_sockets,
    } = snapshot(root, ports);
    println!(
        "fd_probe phase={phase} iteration={iteration} total={total} \
         fixture_files={fixture_files} fixture_sockets={fixture_sockets}"
    );
}

fn check_fds(drain: bool) {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("canonical compiled checkout");
    let hold_tmp = std::env::temp_dir()
        .canonicalize()
        .expect("canonical checkout TMPDIR");
    assert!(
        hold_tmp != checkout && hold_tmp.starts_with(&checkout),
        "set TMPDIR to private scratch inside the exact checkout"
    );
    let scratch = crate::test_tempdir().expect("private checkout probe directory");
    let mut limits = std::mem::MaybeUninit::<libc::rlimit>::uninit();
    // SAFETY: the call fills this writable limits structure on success.
    assert_eq!(
        unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, limits.as_mut_ptr()) },
        0
    );
    // SAFETY: getrlimit returned success above.
    let limits = unsafe { limits.assume_init() };
    println!(
        "fd_probe drain={drain} iterations={ITERATIONS} soft={} hard={}",
        limits.rlim_cur, limits.rlim_max
    );
    let mut ports = BTreeSet::new();
    report("before", 0, scratch.path(), &ports);

    for iteration in 1..=ITERATIONS {
        let node = tempfile::tempdir_in(scratch.path()).expect("new singleton fixture");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("one libtest-style runtime");
        runtime.block_on(async {
            let (mut config, http) = crate::owned_loopback_config(&node.path().join("database"));
            ports.insert(config.cluster.raft_bind.port());
            ports.insert(config.cluster.api_bind.port());
            drop(http);
            crate::canonicalize_storage_roots(&mut config).expect("fixture storage preflight");
            let selected = crate::sharing_fixture_clock::select_applied_singleton(&config)
                .await
                .expect("actual staged singleton");
            assert!(
                selected
                    .local_client()
                    .expect("local voter client")
                    .has_retained_startup_resources(),
                "this probe must exercise the staged ownership path"
            );
            drop(config);
            report("running", iteration, scratch.path(), &ports);
            if drain {
                selected
                    .shutdown()
                    .await
                    .expect("terminal selected Store drain");
            }
            drop(selected);
            report("after_owner", iteration, scratch.path(), &ports);
        });
        drop(runtime);
        report("after_runtime", iteration, scratch.path(), &ports);
    }
}

// Execute each exact case in a new OS process under the same stock defaults.
#[test]
#[ignore = "manual diagnostic, needs a private checkout TMPDIR and a finite outer timeout"]
fn selector_drop_fd_witness() {
    check_fds(false);
}

#[test]
#[ignore = "manual diagnostic, needs a private checkout TMPDIR and a finite outer timeout"]
fn selector_drain_fd_witness() {
    check_fds(true);
}
