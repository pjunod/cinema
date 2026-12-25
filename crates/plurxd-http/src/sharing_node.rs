//! Cinema's own Tailscale node: always in a container, and on a direct macOS
//! or Linux install unless its owner keeps the host's Tailscale
//! ([`crate::sharing_route`]).
//!
//! While sharing is on, this process runs one child `tailscaled` in
//! userspace-networking mode: no TUN device, no added capabilities, no root,
//! Cinema's own user, and nothing shared with a Tailscale the host runs. Its state and control socket live
//! in a private directory under the data directory. Sharing listens behind
//! that node's Serve rule and dials peers through its loopback SOCKS5
//! listener. See docs/features/SHARING-OWN-NODE.md.
use plurx_core::process::{spawn_job_reaped, ChildWork, ReapedChild};
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

/// The node's SOCKS5 listener. Fixed, so a squatter is detectable: the port
/// is trusted only while this process's own child is what listens on it.
pub(crate) const SOCKS: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 32445);
/// The node's WireGuard UDP port. Fixed so that an owner whose path is not
/// direct can publish this one port; nothing requires them to. Outside a
/// container it leaves 41641 to a Tailscale the host may run.
fn wireguard_port() -> u16 {
    if IMAGE.load(Ordering::Acquire) {
        41641
    } else {
        41643
    }
}
/// Whether this process runs in Cinema's container image, whose system paths
/// hold Cinema's own Tailscale programs. Anywhere else those paths belong to
/// the host's Tailscale, which is never run as Cinema's node.
static IMAGE: AtomicBool = AtomicBool::new(false);
pub(crate) fn runs_in_image() {
    IMAGE.store(true, Ordering::Release);
}
/// A Unix socket path longer than this cannot be bound.
const SOCKET_PATH_MAX: usize = if cfg!(target_os = "macos") { 103 } else { 107 };
/// How long a node left by an earlier Cinema process has to stop.
const LEFTOVER_STOP: Duration = Duration::from_secs(5);
const RESTART_MIN: Duration = Duration::from_secs(1);
/// A failed join waits this long before minting another auth key, doubling
/// up to [`JOIN_RETRY_MAX`], so a refusing control plane is not sent a fresh
/// preauthorized key every poll.
pub(crate) const JOIN_RETRY_MIN: Duration = Duration::from_secs(30);
pub(crate) const JOIN_RETRY_MAX: Duration = Duration::from_secs(15 * 60);
const RESTART_MAX: Duration = Duration::from_secs(60);

/// One of the Tailscale programs shipped with Cinema: beside plurxd in a
/// package or app, or in the image's system paths. Only root-owned or
/// self-owned, non-writable regular files are accepted.
pub(crate) fn bundled_program(name: &str) -> Option<PathBuf> {
    let executable = std::env::current_exe().and_then(std::fs::canonicalize).ok();
    candidates(
        executable.as_deref().and_then(Path::parent),
        name,
        IMAGE.load(Ordering::Acquire),
    )
    .into_iter()
    .find_map(|path| crate::sharing_host::trusted_file(&path))
}
fn candidates(beside: Option<&Path>, name: &str, image: bool) -> Vec<PathBuf> {
    // In a shared program directory a neighbour is the host's own Tailscale.
    const SHARED: [&str; 4] = [
        "/usr/bin",
        "/usr/local/bin",
        "/usr/sbin",
        "/opt/homebrew/bin",
    ];
    let mut paths: Vec<PathBuf> = beside
        .filter(|directory| !SHARED.iter().any(|shared| *directory == Path::new(shared)))
        .map(|directory| directory.join(name))
        .into_iter()
        .collect();
    if image {
        paths.extend(
            ["/usr/local/bin", "/usr/bin"].map(|directory| Path::new(directory).join(name)),
        );
    }
    paths
}
/// Whether this Cinema was installed with its own Tailscale programs.
pub(crate) fn available() -> bool {
    bundled_program("tailscaled").is_some() && bundled_program("tailscale").is_some()
}

pub(crate) struct OwnNode {
    directory: PathBuf,
    child: Option<ReapedChild>,
    started: Option<Instant>,
    restart_after: Option<Instant>,
    backoff: Duration,
    /// When disabling key expiry was last tried for this device.
    pub(crate) expiry_attempt: Option<Instant>,
    /// No new auth key is minted before this, after a failed join.
    pub(crate) join_after: Option<Instant>,
    pub(crate) join_backoff: Duration,
    /// Whether a node left by an earlier process has been looked for.
    settled: bool,
}

/// Whether the child had to be started now, or was already running.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Running {
    Started,
    Already { since: Duration },
}

impl OwnNode {
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            child: None,
            started: None,
            restart_after: None,
            backoff: RESTART_MIN,
            expiry_attempt: None,
            join_after: None,
            join_backoff: JOIN_RETRY_MIN,
            settled: false,
        }
    }
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }
    pub(crate) fn socket(&self) -> PathBuf {
        self.directory.join("tailscaled.sock")
    }
    pub(crate) fn state_directory(&self) -> PathBuf {
        self.directory.join("state")
    }
    /// Start the child unless it runs; restart an exited one after backoff.
    pub(crate) async fn ensure_running(&mut self) -> Result<Running, String> {
        if let Some(child) = self.child.as_mut() {
            // A zero timeout polls the wait once: an exited child is reaped.
            match tokio::time::timeout(Duration::ZERO, child.wait()).await {
                Err(_) => {
                    let since = self.started.map_or(Duration::ZERO, |at| at.elapsed());
                    if since > RESTART_MAX {
                        self.backoff = RESTART_MIN;
                    }
                    return Ok(Running::Already { since });
                }
                Ok(status) => {
                    self.child = None;
                    self.restart_after = Some(Instant::now() + self.backoff);
                    self.backoff = (self.backoff * 2).min(RESTART_MAX);
                    let how = match status {
                        Ok(status) => status.to_string(),
                        Err(error) => error.kind().to_string(),
                    };
                    tracing::warn!(%how, "Cinema's own Tailscale node exited; restarting");
                }
            }
        }
        if self.restart_after.is_some_and(|at| Instant::now() < at) {
            return Err("Cinema's own Tailscale node stopped and is restarting.".into());
        }
        let program = bundled_program("tailscaled").ok_or_else(|| {
            "This Cinema was installed without its built-in Tailscale (tailscaled). Update Cinema."
                .to_owned()
        })?;
        if self.socket().as_os_str().len() > SOCKET_PATH_MAX {
            return Err(format!(
                "Cinema's data folder path is too long for its own Tailscale node: {} may have at most {SOCKET_PATH_MAX} characters.",
                self.socket().display()
            ));
        }
        crate::sharing_host::private_directory(&self.directory)
            .and_then(|()| crate::sharing_host::private_directory(&self.state_directory()))
            .map_err(|_| {
                "Cinema's own Tailscale node directory is missing or has unsafe permissions."
                    .to_owned()
            })?;
        stop_leftover(&self.socket()).await?;
        self.settled = true;
        let mut command = tokio::process::Command::new(program);
        command
            .arg("--tun=userspace-networking")
            .arg(format!("--statedir={}", self.state_directory().display()))
            .arg(format!("--socket={}", self.socket().display()))
            .arg(format!("--socks5-server={SOCKS}"))
            .arg(format!("--port={}", wireguard_port()))
            // No upload of this node's logs to Tailscale's log service.
            .arg("--no-logs-no-support")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let child = spawn_job_reaped(
            &mut command,
            ChildWork::background("Cinema's own Tailscale node"),
        )
        .map_err(|error| {
            format!(
                "Cinema's own Tailscale node could not start ({}).",
                error.kind()
            )
        })?;
        tracing::info!("Cinema's own Tailscale node started");
        self.child = Some(child);
        self.started = Some(Instant::now());
        self.restart_after = None;
        Ok(Running::Started)
    }
    /// Stop the child. Its state stays, so turning sharing back on rejoins as
    /// the same device.
    pub(crate) fn stop(&mut self) {
        if self.child.take().is_some() {
            tracing::info!("Cinema's own Tailscale node stopped");
        }
        self.started = None;
        self.restart_after = None;
        self.backoff = RESTART_MIN;
    }
    /// Stop the child, and once per run also a node that an earlier process
    /// left online.
    pub(crate) async fn settle(&mut self) {
        self.stop();
        if !self.settled {
            self.settled = stop_leftover(&self.socket()).await.is_ok();
        }
    }
    /// Whether the SOCKS port is served by this child and nothing else.
    pub(crate) fn owns_socks(&mut self) -> bool {
        let Some(pid) = self.child.as_mut().and_then(ReapedChild::id) else {
            return false;
        };
        socks_owned_by(pid)
    }
}

/// Every listening socket on [`SOCKS`] belongs to `pid`.
#[cfg(target_os = "linux")]
fn socks_owned_by(pid: u32) -> bool {
    let Ok(table) = std::fs::read_to_string("/proc/net/tcp") else {
        return false;
    };
    let listening = listening_inodes(&table, SOCKS.port());
    if listening.is_empty() {
        return false;
    }
    let Ok(descriptors) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    let owned: Vec<String> = descriptors
        .flatten()
        .filter_map(|entry| std::fs::read_link(entry.path()).ok())
        .filter_map(|target| target.to_str().map(str::to_owned))
        .collect();
    listening.iter().all(|inode| {
        owned
            .iter()
            .any(|target| *target == format!("socket:[{inode}]"))
    })
}
/// macOS shows a process its own user's sockets only, so this reads the
/// child's: it holds a listener on [`SOCKS`] itself, and the kernel gives an
/// exact loopback address to one listener and prefers it to a wildcard one.
#[cfg(target_os = "macos")]
fn socks_owned_by(pid: u32) -> bool {
    listens_on(pid, SOCKS.port())
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn socks_owned_by(_pid: u32) -> bool {
    // Own-node mode is selected only on Linux and macOS.
    false
}
#[cfg(target_os = "macos")]
fn listens_on(pid: u32, port: u16) -> bool {
    // <sys/proc_info.h>, which the libc crate does not carry. The kernel
    // returns exactly this many bytes or the call is not trusted.
    const PROC_PIDFDSOCKETINFO: libc::c_int = 3;
    const PROX_FDTYPE_SOCKET: u32 = 2;
    const SOCKET_FDINFO: usize = 792;
    const KIND: usize = 256;
    const LOCAL_PORT: usize = 268;
    const VERSION: usize = 288;
    const LOCAL_V4: usize = 312 + 12;
    const TCP_STATE: usize = 344;
    let Ok(pid) = libc::c_int::try_from(pid) else {
        return false;
    };
    let entry = std::mem::size_of::<libc::proc_fdinfo>();
    let mut table = vec![
        libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0
        };
        4096
    ];
    let Ok(capacity) = libc::c_int::try_from(table.len() * entry) else {
        return false;
    };
    // SAFETY: the buffer is `capacity` writable bytes of plain data.
    let filled = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            table.as_mut_ptr().cast(),
            capacity,
        )
    };
    let count = usize::try_from(filled).unwrap_or(0) / entry;
    table.iter().take(count).any(|fd| {
        if fd.proc_fdtype != PROX_FDTYPE_SOCKET {
            return false;
        }
        let mut info = [0u8; SOCKET_FDINFO];
        // SAFETY: the buffer is SOCKET_FDINFO writable bytes of plain data.
        let read = unsafe {
            libc::proc_pidfdinfo(
                pid,
                fd.proc_fd,
                PROC_PIDFDSOCKETINFO,
                info.as_mut_ptr().cast(),
                SOCKET_FDINFO as libc::c_int,
            )
        };
        let word =
            |at: usize| u32::from_ne_bytes([info[at], info[at + 1], info[at + 2], info[at + 3]]);
        // SOCKINFO_TCP, TSI_S_LISTEN, INI_IPV4; the port is in network order.
        read == SOCKET_FDINFO as libc::c_int
            && word(KIND) == 2
            && word(TCP_STATE) == 1
            && info[VERSION] & 1 == 1
            && info[LOCAL_V4..LOCAL_V4 + 4] == [127, 0, 0, 1]
            && info[LOCAL_PORT..LOCAL_PORT + 2] == port.to_be_bytes()
    })
}

/// End a node that an earlier Cinema process left running when it was killed:
/// it still holds this node's state and ports. Only the process that answers
/// on the socket in Cinema's private directory is considered, and only if it
/// is a `tailscaled`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn stop_leftover(socket: &Path) -> Result<(), String> {
    let Some(pid) = socket_peer(socket) else {
        return Ok(());
    };
    if !program_of(pid).is_some_and(|program| {
        program
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|name| name.trim_end_matches(" (deleted)") == "tailscaled")
    }) {
        return Err(
            "Another program is using the control socket of Cinema's own Tailscale node.".into(),
        );
    }
    tracing::warn!(
        pid,
        "stopping Cinema's own Tailscale node left by an earlier process"
    );
    for signal in [libc::SIGTERM, libc::SIGKILL] {
        // Asked again before each signal, so a reused PID is never signalled.
        if socket_peer(socket) != Some(pid) {
            return Ok(());
        }
        // SAFETY: plain signal to a process this user owns.
        unsafe { libc::kill(pid, signal) };
        let deadline = Instant::now() + LEFTOVER_STOP;
        while Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if socket_peer(socket) != Some(pid) {
                return Ok(());
            }
        }
    }
    Err("Cinema's own Tailscale node from an earlier run is still stopping.".into())
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
async fn stop_leftover(_socket: &Path) -> Result<(), String> {
    Ok(())
}
/// The process that listens on `socket`, if any does.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn socket_peer(socket: &Path) -> Option<libc::pid_t> {
    use std::os::fd::AsRawFd;
    let stream = std::os::unix::net::UnixStream::connect(socket).ok()?;
    #[cfg(target_os = "macos")]
    let (level, option, mut value) = (
        0, /* SOL_LOCAL */
        libc::LOCAL_PEERPID,
        0 as libc::pid_t,
    );
    #[cfg(target_os = "linux")]
    let (level, option, mut value) = (
        libc::SOL_SOCKET,
        libc::SO_PEERCRED,
        libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        },
    );
    let mut length = std::mem::size_of_val(&value) as libc::socklen_t;
    // SAFETY: `value` is `length` writable bytes of the option's own type.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            level,
            option,
            std::ptr::from_mut(&mut value).cast(),
            &mut length,
        )
    };
    #[cfg(target_os = "macos")]
    let pid = value;
    #[cfg(target_os = "linux")]
    let pid = value.pid;
    (result == 0 && pid > 0).then_some(pid)
}
#[cfg(target_os = "linux")]
fn program_of(pid: libc::pid_t) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}
#[cfg(target_os = "macos")]
fn program_of(pid: libc::pid_t) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut buffer = vec![0u8; 4096];
    // SAFETY: the buffer is 4096 writable bytes (PROC_PIDPATHINFO_MAXSIZE).
    let length = unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), 4096) };
    let length = usize::try_from(length).ok().filter(|length| *length > 0)?;
    buffer.truncate(length);
    Some(std::ffi::OsString::from_vec(buffer).into())
}

/// Inodes of sockets listening on 127.0.0.1:`port` in a `/proc/net/tcp`
/// table (addresses are host-order hex; Linux targets are little-endian).
#[cfg(any(target_os = "linux", test))]
fn listening_inodes(table: &str, port: u16) -> Vec<String> {
    let local = format!("0100007F:{port:04X}");
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            (fields.get(1) == Some(&local.as_str()) && fields.get(3) == Some(&"0A"))
                .then(|| fields.get(9).map(|inode| (*inode).to_owned()))
                .flatten()
        })
        .collect()
}

/// The device name this node asks for: `cinema-<server>-<node>`, lower case,
/// letters, digits and hyphens only, at most 63 characters.
pub(crate) fn hostname(server: &str, node: &str) -> String {
    fn label(value: &str, max: usize) -> String {
        let mut out = String::new();
        for c in value.chars().flat_map(char::to_lowercase) {
            if out.len() == max {
                break;
            }
            if c.is_ascii_alphanumeric() {
                out.push(c);
            } else if !out.is_empty() && !out.ends_with('-') {
                out.push('-');
            }
        }
        out.trim_end_matches('-').to_owned()
    }
    let server = label(server, 36);
    let node = label(node, 8);
    let mut name = String::from("cinema");
    for part in [server, node] {
        if !part.is_empty() {
            name.push('-');
            name.push_str(&part);
        }
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostnames_are_dns_labels_unique_per_node() {
        assert_eq!(
            hostname(
                "Living Room Cinema!",
                "0f3c9a2e-7b1d-4c55-9e0a-1234567890ab"
            ),
            "cinema-living-room-cinema-0f3c9a2e"
        );
        assert_eq!(hostname("", "ABC"), "cinema-abc");
        let long = hostname(&"x".repeat(200), &"y".repeat(200));
        assert!(long.len() <= 63, "{long}");
        assert!(long
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'));
    }

    #[test]
    fn only_loopback_listeners_on_the_socks_port_are_considered() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:7EBD 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4242 1 0 100 0 0 10 0\n\
   1: 00000000:7EBD 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4343 1 0 100 0 0 10 0\n\
   2: 0100007F:7EBD 0100007F:9C40 01 00000000:00000000 00:00000000 00000000  1000        0 4444 1 0 100 0 0 10 0\n";
        assert_eq!(SOCKS.port(), 0x7EBD);
        assert_eq!(
            listening_inodes(table, SOCKS.port()),
            vec!["4242".to_owned()]
        );
        assert!(listening_inodes(table, 1).is_empty());
    }

    #[tokio::test]
    async fn a_missing_daemon_is_reported_without_creating_state() {
        let root = tempfile::tempdir().expect("root");
        let mut node = OwnNode::new(root.path().join("sharing-node"));
        if bundled_program("tailscaled").is_none() {
            let error = node.ensure_running().await.expect_err("no daemon");
            assert!(error.contains("without its built-in Tailscale"), "{error}");
            assert!(!node.directory().exists());
        }
        assert!(!node.owns_socks());
        node.stop();
    }

    #[test]
    fn a_host_tailscale_is_never_taken_for_the_bundled_one() {
        let name = "tailscaled";
        assert_eq!(
            candidates(Some(Path::new("/usr/lib/plurx")), name, false),
            [Path::new("/usr/lib/plurx/tailscaled")]
        );
        for shared in ["/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"] {
            assert!(candidates(Some(Path::new(shared)), name, false).is_empty());
        }
        assert_eq!(
            candidates(Some(Path::new("/usr/local/bin")), name, true),
            [
                Path::new("/usr/local/bin/tailscaled"),
                Path::new("/usr/bin/tailscaled")
            ]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_loopback_listener_is_attributed_to_the_process_that_holds_it() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("address").port();
        assert!(listens_on(std::process::id(), port));
        assert!(!listens_on(1, port));
        // A connected socket on the port is not a listener.
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let accepted = listener.accept().expect("accept");
        drop(listener);
        assert!(!listens_on(std::process::id(), port));
        drop((client, accepted));
        let wildcard = std::net::TcpListener::bind("0.0.0.0:0").expect("bind");
        let port = wildcard.local_addr().expect("address").port();
        assert!(!listens_on(std::process::id(), port));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn a_socket_held_by_another_program_is_refused_and_not_signalled() {
        let root = tempfile::tempdir().expect("root");
        let socket = root.path().join("s");
        assert_eq!(socket_peer(&socket), None);
        stop_leftover(&socket).await.expect("nothing left running");
        let held = std::os::unix::net::UnixListener::bind(&socket).expect("bind");
        assert_eq!(socket_peer(&socket), i32::try_from(std::process::id()).ok());
        // This test process is not a tailscaled, so it must survive.
        stop_leftover(&socket).await.expect_err("not Cinema's node");
        drop(held);
        assert_eq!(socket_peer(&socket), None);
    }
}
