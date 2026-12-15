//! A stopped daemon leaves no processes behind.
//!
//! The kernel, not the daemon's child registry, says what is still running: a
//! registry row ends when its owner drops the job, which can come before the
//! child exits. Three callers share this module:
//!
//! - the daemon, after it stops serving and before it writes its shutdown
//!   receipt, ends every descendant ([`reap_descendants`]) and reports any that
//!   would not end, which makes the stop unclean;
//! - the daemon records each child it starts in a [`ChildJournal`], so the next
//!   service launch can end what a crashed or killed daemon left behind
//!   ([`sweep_journal`]) — launchd ends only the daemon's own process group,
//!   and a child that started its own group or session escapes it;
//! - the installer, holding the exclusive launch lock, refuses while any
//!   process still executes from the installed runtime ([`runtime_processes`]).
//!
//! A process is named by its pid and its kernel start time together, and every
//! signal re-reads both first, so a recycled pid is never signalled. Zombies
//! count as gone: they hold no descriptors and run nothing, and reaping them
//! belongs to their parent (Tokio, for the daemon's own children).
use crate::{
    protocol::{ErrorCode, NamedProcessV1},
    Error, Result,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

/// What the kernel reports about one live (not zombie) process.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Facts {
    pid: u32,
    ppid: u32,
    pgid: u32,
    uid: u32,
    /// Kernel start time: microseconds since the epoch on macOS, clock ticks
    /// since boot on Linux. Only ever compared with itself.
    start: u64,
    name: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReapOutcome {
    /// Every process this pass found and signalled.
    pub ended: Vec<NamedProcessV1>,
    /// Those still running when the pass gave up.
    pub survivors: Vec<NamedProcessV1>,
}

/// How long a pass waits for SIGTERM before SIGKILL, and then for SIGKILL.
#[derive(Clone, Copy, Debug)]
pub struct ReapTimings {
    pub terminate: Duration,
    pub kill: Duration,
}
impl ReapTimings {
    /// Media children flush and exit well inside this on SIGTERM.
    pub const SHUTDOWN: Self = Self {
        terminate: Duration::from_secs(3),
        kill: Duration::from_secs(2),
    };
}
const POLL: Duration = Duration::from_millis(50);

/// The journal's file name in the installation's state directory.
pub const JOURNAL_NAME: &str = "child-journal.json";
/// Names the journal path for the daemon the service launch starts.
pub const JOURNAL_ENV: &str = "PLURX_DESKTOP_CHILD_JOURNAL";

/// One child the daemon started, as the journal keeps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JournaledChildV1 {
    pub pid: u32,
    pub start: u64,
    /// Its process group when it was recorded; equal to `pid` when the child
    /// leads its own group or session.
    pub pgid: u32,
}
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChildJournalV1 {
    schema_version: u32,
    children: Vec<JournaledChildV1>,
}

/// End every descendant of `root` (never `root` itself), and every member of
/// a group one of `journal`'s leaders started. Orphans of a group whose
/// leader has already gone are ended only when they execute from under
/// `orphan_root` (see [`collect`]).
pub fn reap_descendants(
    root: u32,
    journal: &[JournaledChildV1],
    orphan_root: Option<&Path>,
    timings: ReapTimings,
) -> ReapOutcome {
    reap(|| collect(Some(root), journal, orphan_root), timings)
}

fn reap(mut find: impl FnMut() -> BTreeMap<u32, Facts>, timings: ReapTimings) -> ReapOutcome {
    let mut seen: BTreeMap<(u32, u64), String> = BTreeMap::new();
    let mut terminated = BTreeSet::new();
    let mut killed = BTreeSet::new();
    let started = Instant::now();
    let mut kill_from: Option<Instant> = None;
    let survivors = loop {
        let live = find();
        for facts in live.values() {
            seen.entry((facts.pid, facts.start))
                .or_insert_with(|| facts.name.clone());
        }
        if live.is_empty() {
            break Vec::new();
        }
        let now = Instant::now();
        if kill_from.is_none() && now.duration_since(started) >= timings.terminate {
            kill_from = Some(now);
        }
        if kill_from.is_some_and(|since| now.duration_since(since) >= timings.kill) {
            break live
                .values()
                .map(|facts| NamedProcessV1 {
                    pid: facts.pid,
                    name: facts.name.clone(),
                })
                .collect();
        }
        for facts in live.values() {
            let key = (facts.pid, facts.start);
            if kill_from.is_some() {
                if killed.insert(key) {
                    signal_exact(facts, libc::SIGKILL);
                }
            } else if terminated.insert(key) {
                signal_exact(facts, libc::SIGTERM);
            }
        }
        std::thread::sleep(POLL);
    };
    ReapOutcome {
        ended: seen
            .into_iter()
            .map(|((pid, _), name)| NamedProcessV1 { pid, name })
            .collect(),
        survivors,
    }
}

/// Live processes to end: `root`'s descendants (walking through zombies,
/// whose children keep them as parent until they are reaped), the journal's
/// recorded children that are still the same processes, and the members of
/// every group such a process leads. A group whose leader is gone may have
/// had its number reused once it emptied, so its remaining members are taken
/// only when they are orphans (parent pid 1), ours, started no earlier than
/// the recorded leader, and executing from under `orphan_root`.
fn collect(
    root: Option<u32>,
    journal: &[JournaledChildV1],
    orphan_root: Option<&Path>,
) -> BTreeMap<u32, Facts> {
    let own = std::process::id();
    // SAFETY: getuid has no failure mode.
    let uid = unsafe { libc::getuid() };
    let _snapshot = Snapshot::take();
    let mut live = BTreeMap::new();
    if let Some(root) = root {
        let mut queue = children(root);
        let mut visited = BTreeSet::new();
        while let Some(pid) = queue.pop() {
            if pid == own || !visited.insert(pid) {
                continue;
            }
            if let Some(facts) = facts(pid) {
                live.insert(pid, facts);
            }
            queue.extend(children(pid));
        }
    }
    let mut leaders: BTreeMap<u32, Option<u64>> = live
        .values()
        .filter(|facts| facts.pgid == facts.pid)
        .map(|facts| (facts.pid, None))
        .collect();
    for child in journal {
        match facts(child.pid) {
            Some(facts) if facts.start == child.start && facts.uid == uid => {
                if facts.pgid == facts.pid {
                    leaders.insert(facts.pid, None);
                }
                live.insert(facts.pid, facts);
            }
            // The leader is gone (or its number now names another process).
            _ if child.pgid == child.pid => {
                leaders.entry(child.pgid).or_insert(Some(child.start));
            }
            _ => {}
        }
    }
    for (pgid, gone_leader_start) in leaders {
        for pid in group_members(pgid) {
            if pid == own || live.contains_key(&pid) {
                continue;
            }
            let Some(facts) = facts(pid) else { continue };
            if facts.uid != uid || facts.pgid != pgid {
                continue;
            }
            let taken = match gone_leader_start {
                None => true,
                Some(leader_start) => {
                    facts.ppid == 1
                        && facts.start >= leader_start
                        && orphan_root.is_some_and(|root| {
                            executable(pid).is_some_and(|exe| exe.starts_with(root))
                        })
                }
            };
            if taken {
                live.insert(pid, facts);
            }
        }
    }
    live
}

/// Signal `expected` only if its pid still names the process it named.
fn signal_exact(expected: &Facts, signal: libc::c_int) {
    if facts(expected.pid).is_some_and(|now| now.start == expected.start) {
        // SAFETY: plain kill(2) on a positive pid just re-identified.
        unsafe { libc::kill(expected.pid as libc::pid_t, signal) };
    }
}

/// The journal of children the running daemon started. It lives in the
/// installation's state directory and is read only by the next service
/// launch. A child is recorded once it exists, so a daemon killed between a
/// spawn and its record leaves that one child to the installer's proof.
pub struct ChildJournal {
    path: PathBuf,
    children: Mutex<Vec<JournaledChildV1>>,
}
impl ChildJournal {
    /// The journal at `path`. The launch that starts this daemon has already
    /// swept it; anything still listed would not end, and stays listed so the
    /// next launch tries again.
    pub fn new(path: PathBuf) -> Self {
        let children = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<ChildJournalV1>(&bytes).ok())
            .filter(|journal| journal.schema_version == 1)
            .map(|journal| journal.children)
            .unwrap_or_default();
        Self {
            path,
            children: Mutex::new(children),
        }
    }

    /// Record a child the daemon just started and drop entries whose process
    /// and group have both ended. Never fails the spawn: an unwritable
    /// journal is reported and the shutdown reap still covers the child.
    pub fn record(&self, pid: u32) {
        let mut children = self.lock();
        children.retain(|child| {
            facts(child.pid).is_some_and(|facts| facts.start == child.start)
                || (child.pgid == child.pid && !group_members(child.pgid).is_empty())
        });
        if let Some(facts) = facts(pid) {
            children.push(JournaledChildV1 {
                pid,
                start: facts.start,
                pgid: facts.pgid,
            });
        }
        if let Err(error) = write_journal(&self.path, &children) {
            eprintln!("child journal {}: {error}", self.path.display());
        }
    }

    pub fn children(&self) -> Vec<JournaledChildV1> {
        self.lock().clone()
    }

    /// After a reap with no survivors nothing recorded is left to sweep.
    pub fn clear(&self) -> std::io::Result<()> {
        let mut children = self.lock();
        children.clear();
        remove_journal(&self.path)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<JournaledChildV1>> {
        self.children
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn write_journal(path: &Path, children: &[JournaledChildV1]) -> std::io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)?;
    let journal = ChildJournalV1 {
        schema_version: 1,
        children: children.to_vec(),
    };
    file.write_all(&serde_json::to_vec(&journal).map_err(std::io::Error::other)?)?;
    // The journal outlives a crashed process, not a crashed kernel: a reboot
    // ends every child anyway, so no fsync.
    std::fs::rename(&temporary, path)
}

fn remove_journal(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// End what an earlier daemon generation left running, from its journal, and
/// remove the journal. A missing journal means nothing was recorded. A journal
/// that cannot be read is an error: unknown is not "nothing left".
pub fn sweep_journal(
    path: &Path,
    orphan_root: Option<&Path>,
    timings: ReapTimings,
) -> Result<ReapOutcome> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ReapOutcome::default())
        }
        Err(error) => return Err(error.into()),
    };
    let journal: ChildJournalV1 = serde_json::from_slice(&bytes).map_err(|error| {
        Error::new(
            ErrorCode::InvalidInstallation,
            format!("unreadable child journal: {error}"),
        )
    })?;
    if journal.schema_version != 1 {
        return Err(Error::new(
            ErrorCode::InvalidInstallation,
            "unsupported child journal schema",
        ));
    }
    let outcome = reap(|| collect(None, &journal.children, orphan_root), timings);
    if outcome.survivors.is_empty() {
        remove_journal(path)?;
    }
    Ok(outcome)
}

/// Processes, other than this one, executing from under `runtime` — any
/// version closure, not only the selected one: a child of a superseded
/// version is exactly what must not outlive an installation.
pub fn runtime_processes(runtime: &Path) -> Result<Vec<NamedProcessV1>> {
    let root = match std::fs::canonicalize(runtime) {
        Ok(root) => root.join("versions"),
        // Nothing runs from a runtime that does not exist.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    Ok(under(
        crate::process::executables_by_pid()?,
        &root,
        std::process::id(),
    ))
}
fn under(running: Vec<(u32, PathBuf)>, root: &Path, own: u32) -> Vec<NamedProcessV1> {
    running
        .into_iter()
        .filter(|(pid, exe)| *pid != own && exe.starts_with(root))
        .map(|(pid, exe)| NamedProcessV1 {
            pid,
            name: facts(pid).map(|facts| facts.name).unwrap_or_else(|| {
                exe.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default()
            }),
        })
        .collect()
}

/// "ffmpeg (pid 4012), ffprobe (pid 4013)", for refusals.
pub fn describe(processes: &[NamedProcessV1]) -> String {
    processes
        .iter()
        .map(|p| {
            let name: String = p
                .name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                .take(32)
                .collect();
            format!(
                "{} (pid {})",
                if name.is_empty() { "unnamed" } else { &name },
                p.pid
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(target_os = "macos")]
fn facts(pid: u32) -> Option<Facts> {
    let pid = libc::pid_t::try_from(pid).ok().filter(|pid| *pid > 0)?;
    // SAFETY: POD out-parameter sized for the call.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of_val(&info) as libc::c_int;
    // SAFETY: caller-owned buffer of `size` bytes. Fails (ESRCH) for a zombie.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    if n != size || info.pbi_status == libc::SZOMB {
        return None;
    }
    let text = |raw: &[libc::c_char]| {
        let bytes: Vec<u8> = raw
            .iter()
            .take_while(|c| **c != 0)
            .map(|c| *c as u8)
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let name = Some(text(&info.pbi_name))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| text(&info.pbi_comm));
    Some(Facts {
        pid: info.pbi_pid,
        ppid: info.pbi_ppid,
        pgid: info.pbi_pgid,
        uid: info.pbi_uid,
        start: info
            .pbi_start_tvsec
            .saturating_mul(1_000_000)
            .saturating_add(info.pbi_start_tvusec),
        name,
    })
}

/// Children of `pid`, zombies included, from a libproc list call that
/// returns how many pids it wrote.
#[cfg(target_os = "macos")]
fn pid_list(
    list: unsafe extern "C" fn(libc::pid_t, *mut libc::c_void, libc::c_int) -> libc::c_int,
    of: u32,
) -> Vec<u32> {
    let Ok(of) = libc::pid_t::try_from(of) else {
        return Vec::new();
    };
    let mut capacity = 256usize;
    loop {
        let mut pids = vec![0 as libc::pid_t; capacity];
        let bytes = (capacity * std::mem::size_of::<libc::pid_t>()) as libc::c_int;
        // SAFETY: caller-owned buffer of exactly `bytes` bytes.
        let n = unsafe { list(of, pids.as_mut_ptr().cast(), bytes) };
        if n <= 0 {
            return Vec::new();
        }
        if (n as usize) < capacity {
            pids.truncate(n as usize);
            return pids
                .into_iter()
                .filter_map(|pid| u32::try_from(pid).ok().filter(|pid| *pid > 0))
                .collect();
        }
        capacity *= 2;
    }
}
#[cfg(target_os = "macos")]
fn children(pid: u32) -> Vec<u32> {
    pid_list(libc::proc_listchildpids, pid)
}
#[cfg(target_os = "macos")]
fn group_members(pgid: u32) -> Vec<u32> {
    pid_list(libc::proc_listpgrppids, pgid)
}
#[cfg(target_os = "macos")]
fn executable(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: caller-owned buffer; size passed to libproc.
    let len = unsafe {
        libc::proc_pidpath(
            libc::pid_t::try_from(pid).ok()?,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
        )
    };
    (len > 0).then(|| {
        buf.truncate(len as usize);
        std::ffi::OsString::from_vec(buf).into()
    })
}

/// `/proc/<pid>/stat` with its fields after the command name, and that name.
#[cfg(target_os = "linux")]
fn stat(pid: u32) -> Option<(String, Vec<String>)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // comm may contain spaces and ')'; the last ')' terminates it.
    let (head, rest) = stat.rsplit_once(')')?;
    let name = head.split_once('(')?.1.to_string();
    Some((name, rest.split_whitespace().map(str::to_string).collect()))
}
#[cfg(target_os = "linux")]
fn facts(pid: u32) -> Option<Facts> {
    use std::os::unix::fs::MetadataExt;
    let (name, fields) = stat(pid)?;
    // fields[0] is the state; a zombie or dead task is gone.
    if matches!(fields.first()?.as_str(), "Z" | "X" | "x") {
        return None;
    }
    let uid = std::fs::metadata(format!("/proc/{pid}")).ok()?.uid();
    Some(Facts {
        pid,
        ppid: fields.get(1)?.parse().ok()?,
        pgid: fields.get(2)?.parse().ok()?,
        uid,
        start: fields.get(19)?.parse().ok()?,
        name,
    })
}
#[cfg(target_os = "linux")]
fn all_pids() -> Vec<u32> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect()
}
/// (pid, ppid, pgid) of every process, zombies included, read once per
/// [`collect`] pass so a tree walk costs one `/proc` scan, not one per node.
#[cfg(target_os = "linux")]
fn links() -> Vec<(u32, u32, u32)> {
    all_pids()
        .into_iter()
        .filter_map(|pid| {
            let (_, fields) = stat(pid)?;
            Some((
                pid,
                fields.get(1)?.parse().ok()?,
                fields.get(2)?.parse().ok()?,
            ))
        })
        .collect()
}
#[cfg(target_os = "linux")]
thread_local! {
    static LINKS: std::cell::RefCell<Option<Vec<(u32, u32, u32)>>> =
        const { std::cell::RefCell::new(None) };
}
/// Holds this thread's `/proc` snapshot for one [`collect`] pass.
struct Snapshot;
impl Snapshot {
    fn take() -> Self {
        #[cfg(target_os = "linux")]
        LINKS.with(|cached| *cached.borrow_mut() = Some(links()));
        Self
    }
}
impl Drop for Snapshot {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        LINKS.with(|cached| *cached.borrow_mut() = None);
    }
}
#[cfg(target_os = "linux")]
fn linked(select: impl Fn(&(u32, u32, u32)) -> bool) -> Vec<u32> {
    let pick = |links: &[(u32, u32, u32)]| {
        links
            .iter()
            .filter(|link| select(link))
            .map(|link| link.0)
            .collect()
    };
    // Outside a pass, read `/proc` afresh rather than keep a stale table.
    LINKS.with(|cached| match cached.borrow().as_deref() {
        Some(links) => pick(links),
        None => pick(&links()),
    })
}
#[cfg(target_os = "linux")]
fn children(pid: u32) -> Vec<u32> {
    linked(|link| link.1 == pid)
}
#[cfg(target_os = "linux")]
fn group_members(pgid: u32) -> Vec<u32> {
    linked(|link| link.2 == pgid)
}
#[cfg(target_os = "linux")]
fn executable(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn facts(_pid: u32) -> Option<Facts> {
    None
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn children(_pid: u32) -> Vec<u32> {
    Vec::new()
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn group_members(_pgid: u32) -> Vec<u32> {
    Vec::new()
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn executable(_pid: u32) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};

    const QUICK: ReapTimings = ReapTimings {
        terminate: Duration::from_secs(2),
        kill: Duration::from_secs(2),
    };

    /// A shell standing in for the daemon. It starts what `script` says and
    /// prints one pid per line once everything is running, then waits.
    #[allow(
        clippy::disallowed_methods,
        reason = "fixture stand-in for the daemon; the test kills and waits it"
    )]
    fn daemon(script: &str, lines: usize) -> (Child, Vec<u32>) {
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            // `read` is a builtin: the stand-in outlives its children until
            // the test drops its stdin.
            .arg(format!("{script}\nread _"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("fixture daemon");
        use std::io::BufRead;
        let mut out = std::io::BufReader::new(child.stdout.take().expect("stdout"));
        let pids = (0..lines)
            .map(|_| {
                let mut line = String::new();
                out.read_line(&mut line).expect("pid line");
                line.trim().parse().expect("pid")
            })
            .collect();
        (child, pids)
    }

    /// Start `command` in the background leading its own group, as
    /// `process_group(0)` and `setsid` children do, and print its pid. Linux
    /// shells drop job control without a terminal, so use util-linux
    /// `setsid` there (it execs in place: `$!` is the leader); macOS has no
    /// `setsid` tool, and its shell keeps `set -m` without a terminal.
    fn own_group(command: &str) -> String {
        if cfg!(target_os = "linux") {
            format!("setsid {command} & echo $!")
        } else {
            format!("set -m\n{command} & echo $!\nset +m")
        }
    }

    fn alive(pid: u32) -> bool {
        facts(pid).is_some()
    }

    /// End the stand-in and everything under it, never touching other
    /// tests' processes (they share this test binary's parent pid).
    fn settle(mut daemon: Child) {
        let _ = reap_descendants(daemon.id(), &[], None, QUICK);
        let _ = daemon.kill();
        let _ = daemon.wait();
    }

    #[test]
    fn a_stop_ends_children_in_the_daemons_group_and_in_their_own() {
        // The first child stays in the stand-in's group; the second leads its
        // own, and its grandchild stays in that one.
        let (fixture, pids) = daemon(
            &format!(
                "sleep 60 & echo $!\n{}",
                own_group("sh -c 'sleep 60 & echo $!; wait'")
            ),
            3,
        );
        let root = fixture.id();
        assert!(
            pids.iter().all(|pid| alive(*pid)),
            "fixture started {pids:?}"
        );
        let own_groups = pids
            .iter()
            .filter(|pid| facts(**pid).is_some_and(|f| f.pgid == **pid))
            .count();
        assert_eq!(own_groups, 1, "one child leads its own group");
        let outcome = reap_descendants(root, &[], None, QUICK);
        assert!(outcome.survivors.is_empty(), "{outcome:?}");
        for pid in &pids {
            assert!(!alive(*pid), "pid {pid} outlived the reap");
            assert!(outcome.ended.iter().any(|p| p.pid == *pid), "{outcome:?}");
        }
        assert!(alive(root), "the root itself is never signalled");
        settle(fixture);
    }

    #[test]
    fn a_child_that_ignores_sigterm_is_killed_and_one_that_cannot_die_is_named() {
        let (fixture, pids) = daemon(
            "sh -c 'trap \"\" TERM; echo $$; while :; do sleep 1; done' &",
            1,
        );
        let outcome = reap_descendants(fixture.id(), &[], None, QUICK);
        assert!(outcome.survivors.is_empty(), "{outcome:?}");
        assert!(!alive(pids[0]));
        settle(fixture);

        // A zero kill wait gives SIGKILL no time: the survivor is reported.
        let (fixture, pids) = daemon(
            "sh -c 'trap \"\" TERM; echo $$; while :; do sleep 1; done' &",
            1,
        );
        let outcome = reap_descendants(
            fixture.id(),
            &[],
            None,
            ReapTimings {
                terminate: Duration::from_millis(100),
                kill: Duration::ZERO,
            },
        );
        assert!(
            outcome.survivors.iter().any(|p| p.pid == pids[0]),
            "{outcome:?}"
        );
        settle(fixture);
    }

    #[test]
    fn the_journal_sweep_ends_what_a_killed_daemon_left_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("plurx-child-journal-{}", uuid_like()));
        std::fs::create_dir(&dir).expect("scratch");
        let path = dir.join("children.json");
        let journal = ChildJournal::new(path.clone());
        // The daemon's child leads its own group; its grandchild stays in it.
        let (fixture, pids) = daemon(&own_group("sh -c 'sleep 60 & echo $!; wait'"), 2);
        let leader = *pids
            .iter()
            .find(|pid| facts(**pid).is_some_and(|f| f.pgid == **pid))
            .expect("one fixture child leads its own group");
        let grandchild = *pids.iter().find(|pid| **pid != leader).expect("grandchild");
        assert_eq!(facts(grandchild).expect("live").pgid, leader);
        journal.record(leader);
        assert_eq!(journal.children().len(), 1);
        let (bystander, other) = daemon("sleep 60 & echo $!", 1);
        // The daemon dies without reaping: its children are orphaned.
        let mut fixture = fixture;
        fixture.kill().expect("kill the stand-in daemon");
        fixture.wait().expect("reap the stand-in daemon");
        assert!(alive(leader) && alive(grandchild));
        let outcome = sweep_journal(&path, None, QUICK).expect("sweep");
        assert!(outcome.survivors.is_empty(), "{outcome:?}");
        assert!(!alive(leader) && !alive(grandchild), "{outcome:?}");
        assert!(
            alive(other[0]),
            "a process the journal never named is left alone"
        );
        assert!(!path.exists(), "a clean sweep removes the journal");
        settle(bystander);
        std::fs::remove_dir_all(dir).expect("scratch");
    }

    #[test]
    fn a_recorded_pid_that_now_names_another_process_is_not_signalled() {
        let (fixture, pids) = daemon("sleep 60 & echo $!", 1);
        let stale = JournaledChildV1 {
            pid: pids[0],
            start: facts(pids[0]).expect("live").start + 1,
            pgid: fixture.id(),
        };
        let found = collect(None, &[stale], None);
        assert!(found.is_empty(), "{found:?}");
        settle(fixture);
    }

    #[test]
    fn what_a_sweep_could_not_end_stays_journaled_for_the_next_launch() {
        let dir = std::env::temp_dir().join(format!("plurx-child-journal-{}", uuid_like()));
        std::fs::create_dir(&dir).expect("scratch");
        let path = dir.join("children.json");
        let survivor = JournaledChildV1 {
            pid: 4012,
            start: 7,
            pgid: 4012,
        };
        write_journal(&path, &[survivor]).expect("journal left by a sweep");
        let journal = ChildJournal::new(path.clone());
        assert_eq!(journal.children(), vec![survivor]);
        journal.clear().expect("clear");
        assert!(!path.exists());
        std::fs::remove_dir_all(dir).expect("scratch");
    }

    #[test]
    fn an_unreadable_journal_is_an_error_and_a_missing_one_is_empty() {
        let dir = std::env::temp_dir().join(format!("plurx-child-journal-{}", uuid_like()));
        std::fs::create_dir(&dir).expect("scratch");
        let path = dir.join("children.json");
        assert_eq!(
            sweep_journal(&path, None, QUICK).expect("missing journal"),
            ReapOutcome::default()
        );
        std::fs::write(&path, b"{").expect("torn journal");
        assert!(sweep_journal(&path, None, QUICK).is_err());
        std::fs::remove_dir_all(dir).expect("scratch");
    }

    #[test]
    fn processes_running_from_the_runtime_are_named() {
        let (fixture, pids) = daemon("sleep 60 & echo $!", 1);
        // `$!` is printed as soon as the shell forks, so the child may still
        // be the shell until it execs `sleep`: scan until it is.
        let deadline = Instant::now() + Duration::from_secs(10);
        let (running, pid, exe) = loop {
            let running = crate::process::executables_by_pid().expect("scan");
            let child = running.iter().find(|(pid, _)| *pid == pids[0]).cloned();
            let exec_done = facts(pids[0]).is_some_and(|facts| facts.name == "sleep");
            if let Some((pid, exe)) = child.filter(|_| exec_done) {
                break (running, pid, exe);
            }
            assert!(Instant::now() < deadline, "the child never ran sleep");
            std::thread::sleep(POLL);
        };
        let root = exe.parent().expect("bin").to_path_buf();
        let named = under(running, &root, std::process::id());
        assert!(
            named.iter().any(|p| p.pid == pid && p.name == "sleep"),
            "{named:?}"
        );
        assert!(describe(&named).contains(&format!("sleep (pid {pid})")));
        let elsewhere = under(
            vec![
                (pid, exe.clone()),
                (std::process::id(), root.join("ffmpeg")),
            ],
            Path::new("/nonexistent/runtime/versions"),
            std::process::id(),
        );
        assert!(elsewhere.is_empty(), "{elsewhere:?}");
        let own = under(vec![(7, root.join("x"))], &root, 7);
        assert!(own.is_empty(), "the installer never names itself");
        settle(fixture);
    }

    fn uuid_like() -> String {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        )
    }
}
