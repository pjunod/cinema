//! Cinema's own Tailscale node, for a Cinema that runs in a container.
//!
//! The container cannot see its host's Tailscale, and the owner gives Cinema
//! no host component. So, while sharing is on, this process runs one child
//! `tailscaled` in userspace-networking mode: no TUN device, no added
//! capabilities, the container's own user. Its state and control socket live
//! in a private directory under the data directory. Sharing listens behind
//! that node's Serve rule and dials peers through its loopback SOCKS5
//! listener. See docs/features/SHARING-OWN-NODE.md.
use plurx_core::process::{spawn_job_reaped, ChildWork, ReapedChild};
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// The node's SOCKS5 listener. Fixed, so a squatter is detectable: the port
/// is trusted only while this process's own child is what listens on it.
pub(crate) const SOCKS: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 32445);
/// The node's WireGuard UDP port. Fixed so that an owner whose path is not
/// direct can publish this one port; nothing requires them to.
const WIREGUARD_PORT: &str = "41641";
const RESTART_MIN: Duration = Duration::from_secs(1);
/// A failed join waits this long before minting another auth key, doubling
/// up to [`JOIN_RETRY_MAX`], so a refusing control plane is not sent a fresh
/// preauthorized key every poll.
pub(crate) const JOIN_RETRY_MIN: Duration = Duration::from_secs(30);
pub(crate) const JOIN_RETRY_MAX: Duration = Duration::from_secs(15 * 60);
const RESTART_MAX: Duration = Duration::from_secs(60);

/// The image installs the daemon beside its CLI; only root-owned or
/// self-owned, non-writable regular files are accepted.
fn daemon_program() -> Option<PathBuf> {
    ["/usr/local/bin/tailscaled", "/usr/bin/tailscaled"]
        .into_iter()
        .find_map(|path| crate::sharing_host::trusted_file(Path::new(path)))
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
        let program = daemon_program().ok_or_else(|| {
            "This Cinema image does not include Tailscale (tailscaled). Update the image."
                .to_owned()
        })?;
        crate::sharing_host::private_directory(&self.directory)
            .and_then(|()| crate::sharing_host::private_directory(&self.state_directory()))
            .map_err(|_| {
                "Cinema's own Tailscale node directory is missing or has unsafe permissions."
                    .to_owned()
            })?;
        let mut command = tokio::process::Command::new(program);
        command
            .arg("--tun=userspace-networking")
            .arg(format!("--statedir={}", self.state_directory().display()))
            .arg(format!("--socket={}", self.socket().display()))
            .arg(format!("--socks5-server={SOCKS}"))
            .arg(format!("--port={WIREGUARD_PORT}"))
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
#[cfg(not(target_os = "linux"))]
fn socks_owned_by(_pid: u32) -> bool {
    // Own-node mode is selected only inside Linux containers.
    false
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
        if daemon_program().is_none() {
            let error = node.ensure_running().await.expect_err("no daemon");
            assert!(error.contains("does not include Tailscale"), "{error}");
            assert!(!node.directory().exists());
        }
        assert!(!node.owns_socks());
        node.stop();
    }
}
