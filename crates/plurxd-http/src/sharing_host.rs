//! Node-local host reconciliation. Host facts are observations, never authority
//! to disable Sharing or admit a peer. [`crate::sharing_route`] says whether
//! sharing uses the host's Tailscale or Cinema's own node
//! ([`crate::sharing_node`]), which needs nothing from the host.
use crate::clock::clock_ms;
use crate::state::AppState;
use plurx_core::{
    config::SharingListenerProfile,
    sharing::{
        is_tailnet_address, validate_endpoints, Endpoint, MutationOutcome, OLDER_CINEMA_ENDPOINTS,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

const LIMIT: usize = 256 * 1024;
const TARGET: &str = "127.0.0.1:32444";
const PORT: u16 = 32443;
const POLL: Duration = Duration::from_secs(5);

#[cfg(any(target_os = "macos", test))]
fn legacy_launchd_identity(output: &[u8], service: &str) -> Option<(u32, PathBuf, PathBuf)> {
    let text = std::str::from_utf8(output).ok()?;
    if !text.trim_end().ends_with("\n}") {
        return None;
    }
    let mut lines = text.lines();
    if lines.next()? != format!("{service} = {{") {
        return None;
    }
    let (mut pid, mut program, mut path) = (None, None, None);
    for line in lines {
        // launchctl indents first-level attributes with one tab. Nested
        // arguments/environment values cannot supply process identity.
        if let Some(value) = line.strip_prefix("\tpid = ") {
            if pid.is_some() {
                return None;
            }
            pid = Some(value.parse::<u32>().ok()?);
        } else if let Some(value) = line.strip_prefix("\tprogram = ") {
            if program.is_some() || value.is_empty() {
                return None;
            }
            program = Some(PathBuf::from(value));
        } else if let Some(value) = line.strip_prefix("\tpath = ") {
            if path.is_some() || value.is_empty() {
                return None;
            }
            path = Some(PathBuf::from(value));
        }
    }
    Some((pid.filter(|pid| *pid > 1)?, program?, path?))
}

#[cfg(all(unix, any(target_os = "macos", test)))]
fn legacy_service_matches(
    output: &[u8],
    service: &str,
    pid: u32,
    executable: &Path,
    registration: &Path,
    uid: u32,
) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Some((observed_pid, program, path)) = legacy_launchd_identity(output, service) else {
        return false;
    };
    if observed_pid != pid || path != registration || uid == 0 {
        return false;
    }
    let Ok(definition) = std::fs::symlink_metadata(registration) else {
        return false;
    };
    if !definition.is_file() || definition.uid() != uid || definition.mode() & 0o022 != 0 {
        return false;
    }
    let (Ok(program), Ok(executable)) = (program.canonicalize(), executable.canonicalize()) else {
        return false;
    };
    let Ok(binary) = std::fs::metadata(&executable) else {
        return false;
    };
    program == executable
        && binary.is_file()
        && [0, uid].contains(&binary.uid())
        && binary.mode() & 0o022 == 0
}

#[cfg(target_os = "macos")]
async fn legacy_native_service() -> bool {
    // A legacy --server-only LaunchAgent has no desktop-control environment.
    // Prove that launchd owns this exact process before allowing host changes.
    // SAFETY: geteuid has no pointer arguments or side effects.
    let uid = unsafe { libc::geteuid() };
    let Ok(home) = plurx_desktop_control::installation::home_for(uid) else {
        return false;
    };
    let Ok(executable) = std::env::current_exe() else {
        return false;
    };
    let service = format!("gui/{uid}/com.plurx.plurxd");
    let Ok(output) = command_with_timeout(
        Path::new("/bin/launchctl"),
        &["print", &service],
        Duration::from_secs(2),
    )
    .await
    else {
        return false;
    };
    legacy_service_matches(
        &output,
        &service,
        std::process::id(),
        &executable,
        &home.join("Library/LaunchAgents/com.plurx.plurxd.plist"),
        uid,
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SetupState {
    #[default]
    Pending,
    Disabled,
    Ready,
    TailscaleMissing,
    SignInRequired,
    PermissionRequired,
    PortConflict,
    NativeSetupRequired,
    /// Cinema's own node has no Tailscale sign-in yet: no API key is saved and
    /// the sign-in link has not been used.
    NodeSignInRequired,
    /// Tailnet Lock is on and Cinema's own node is not yet signed.
    TailnetLocked,
    Unavailable,
}
#[derive(Clone, Default, Serialize)]
pub(crate) struct SetupStatus {
    pub state: SetupState,
    pub message: String,
    /// The concrete step that failed, in the host tool's own words where it
    /// gave any. Empty when the state needs no further explanation.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
    pub checked_at_ms: Option<i64>,
    /// Fresh control-plane observation, separate from forwarding readiness.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tailscale_online: Option<bool>,
    /// Which Tailscale account and tailnet this host is signed in to, when
    /// the host could be observed. Another owner's device share must be
    /// accepted with this account for this Cinema to reach their server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tailscale: Option<TailscaleIdentity>,
    /// Cinema's own node only: the link that signs it in, while a sign-in
    /// started without an API key is waiting. Shown to administrators on the
    /// Sharing page; never logged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_in_url: Option<String>,
    /// Cinema's own node only: when its node key expires, or `None` once
    /// expiry is disabled for its device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_expiry: Option<String>,
    /// This Cinema runs its own Tailscale node.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub own_node: bool,
    /// Cinema runs in a container, where its own node is the only choice.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub container: bool,
    /// The chosen Tailscale; `None` before the first pass.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<crate::sharing_route::Route>,
    /// Cinema's own node is chosen but not ready yet, so the host's Tailscale
    /// still carries sharing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub switching: bool,
    /// Cinema was installed with its own Tailscale programs.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub own_node_available: bool,
    /// The host's Tailscale carries sharing, and this server still holds the
    /// sign-in of an own node it used before.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub own_node_kept: bool,
    /// The address this server had on its host's Tailscale, still published
    /// until the owner retires it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retiring: Option<String>,
    /// A host sharing component from an earlier release is still installed or
    /// configured; `scripts/uninstall-sharing-host` removes it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub legacy_host_component: bool,
}
/// This host's own Tailscale identity, as reported by its local CLI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TailscaleIdentity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailnet: Option<String>,
    pub dns_name: String,
    pub ipv4: Ipv4Addr,
}
/// A failed setup observation and the concrete step that failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    pub state: SetupState,
    pub detail: String,
}
impl From<SetupState> for Failure {
    fn from(state: SetupState) -> Self {
        Self {
            state,
            detail: String::new(),
        }
    }
}
impl Failure {
    fn new(state: SetupState, detail: impl Into<String>) -> Self {
        Self {
            state,
            detail: detail.into(),
        }
    }
}
type Setup<T> = Result<T, Failure>;
/// Host tool output shown to an administrator: one bounded printable line,
/// with links removed so a sign-in URL never reaches a log or a page.
fn excerpt(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let mut out = String::new();
    for word in line.split_whitespace() {
        let word = if word.contains("http://") || word.contains("https://") {
            "<link>"
        } else {
            word
        };
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(word.chars().filter(|c| !c.is_control()));
        if out.chars().count() > 240 {
            out = out.chars().take(240).collect::<String>() + "…";
            break;
        }
    }
    out
}
fn bounded_label(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.len() <= 256 && !v.chars().any(char::is_control))
        .map(str::to_owned)
}
impl SetupState {
    fn status(self) -> SetupStatus {
        SetupStatus { state: self, detail: String::new(), checked_at_ms: Some(clock_ms()), tailscale_online: None, tailscale: None, sign_in_url: None, key_expiry: None, own_node: false, container: false, route: None, switching: false, own_node_available: false, own_node_kept: false, retiring: None, legacy_host_component: false, message: match self {
            Self::Pending => "Setting up the private connection…",
            Self::Disabled => "Sharing is disabled.",
            Self::Ready => "Private host setup is configured. Pair another Cinema to verify the connection.",
            Self::TailscaleMissing => "Install Tailscale on this Cinema's host, then sign in. Cinema will retry automatically.",
            Self::SignInRequired => "Open Tailscale on this Cinema's host and sign in. Cinema will retry automatically.",
            Self::PermissionRequired => "Allow Cinema to configure Tailscale on this host, then retry.",
            Self::PortConflict => "Another Tailscale rule uses Cinema's private port. Cinema has preserved that rule; resolve the conflict on this host.",
            Self::NativeSetupRequired => "Native sharing needs Cinema's listener at 127.0.0.1:32444 and private TCP forwarding from port 32443. Start the installed Cinema service for automatic setup, or configure this forwarding on the host.",
            Self::NodeSignInRequired => "Cinema joins Tailscale as its own device. Save a Tailscale API key under Private network, or open the sign-in link, and Cinema finishes by itself.",
            Self::TailnetLocked => "Tailnet Lock is on for this tailnet. Sign Cinema's device from one of your trusted devices; Cinema retries automatically.",
            Self::Unavailable => "Private host setup could not be verified. Check Tailscale on this host; Cinema will retry automatically.",
        }.into() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HostAddress {
    ipv4: Ipv4Addr,
    ipv6: Option<Ipv6Addr>,
    ts_fqdn: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tailscale_online: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    login_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tailnet: Option<String>,
}
impl HostAddress {
    pub(crate) fn identity(&self) -> TailscaleIdentity {
        // A Docker host report is another process's file: bound it here too.
        TailscaleIdentity {
            login_name: bounded_label(self.login_name.as_deref()),
            tailnet: bounded_label(self.tailnet.as_deref()),
            dns_name: self.ts_fqdn.clone(),
            ipv4: self.ipv4,
        }
    }
    fn endpoint(&self, pin: String) -> Result<Endpoint, SetupState> {
        let endpoint = Endpoint {
            ipv4: self.ipv4,
            ipv6: self.ipv6,
            ts_fqdn: self.ts_fqdn.clone(),
            port: PORT,
            spki_sha256: pin,
        };
        validate_endpoints(std::slice::from_ref(&endpoint)).map_err(|_| SetupState::Unavailable)?;
        Ok(endpoint)
    }
}
pub(crate) fn private_directory(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let m = std::fs::symlink_metadata(path)?;
    if !m.is_dir() {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if m.mode() & 0o077 != 0 || m.uid() != unsafe { libc::geteuid() } {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(())
}
pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    use std::io::Write;
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&temporary)?;
        file.write_all(&serde_json::to_vec(value)?)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}
/// A small private JSON file this process (or root) wrote.
pub(crate) fn read_json(path: &Path) -> Result<serde_json::Value, SetupState> {
    use std::io::Read;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(|_| SetupState::Unavailable)?;
    let metadata = file.metadata().map_err(|_| SetupState::Unavailable)?;
    if !metadata.is_file() || metadata.len() > LIMIT as u64 {
        return Err(SetupState::Unavailable);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no pointer arguments or side effects.
        if metadata.mode() & 0o022 != 0
            || ![0, unsafe { libc::geteuid() }].contains(&metadata.uid())
        {
            return Err(SetupState::Unavailable);
        }
    }
    let mut bytes = Vec::new();
    file.take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| SetupState::Unavailable)?;
    if bytes.len() > LIMIT {
        return Err(SetupState::Unavailable);
    }
    serde_json::from_slice(&bytes).map_err(|_| SetupState::Unavailable)
}

fn tailscale_program() -> Result<PathBuf, SetupState> {
    #[cfg(target_os = "macos")]
    let paths = [
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        "/opt/homebrew/bin/tailscale",
        "/usr/local/bin/tailscale",
    ];
    #[cfg(target_os = "windows")]
    let paths = [r"C:\Program Files\Tailscale\tailscale.exe"];
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let paths = ["/usr/bin/tailscale", "/usr/local/bin/tailscale"];
    paths
        .into_iter()
        .find_map(|path| trusted_file(Path::new(path)))
        .ok_or(SetupState::TailscaleMissing)
}
/// `path` resolved, if it is a regular file owned by root or this process and
/// writable by nobody else.
pub(crate) fn trusted_file(path: &Path) -> Option<PathBuf> {
    let path = std::fs::canonicalize(path).ok()?;
    let m = std::fs::metadata(&path).ok()?;
    if !m.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no pointer arguments or side effects.
        if m.mode() & 0o022 != 0 || ![0, unsafe { libc::geteuid() }].contains(&m.uid()) {
            return None;
        }
    }
    Some(path)
}
/// The Tailscale CLI, and for Cinema's own node the control socket of that
/// node, which every invocation then names.
pub(crate) struct Cli {
    program: PathBuf,
    socket: Option<PathBuf>,
}
impl Cli {
    pub(crate) fn host(program: &Path) -> Self {
        Self {
            program: program.to_path_buf(),
            socket: None,
        }
    }
    pub(crate) fn own(program: &Path, socket: PathBuf) -> Self {
        Self {
            program: program.to_path_buf(),
            socket: Some(socket),
        }
    }
    fn args(&self, args: &[&str]) -> Vec<String> {
        self.socket
            .iter()
            .map(|socket| format!("--socket={}", socket.display()))
            .chain(args.iter().map(|arg| (*arg).to_owned()))
            .collect()
    }
    async fn run(&self, args: &[&str]) -> Setup<Vec<u8>> {
        let full = self.args(args);
        command(
            &self.program,
            &full.iter().map(String::as_str).collect::<Vec<_>>(),
        )
        .await
    }
    async fn mutate(&self, args: &[&str]) -> Setup<Vec<u8>> {
        let full = self.args(args);
        command_mutation(
            &self.program,
            &full.iter().map(String::as_str).collect::<Vec<_>>(),
        )
        .await
    }
    async fn json(&self, args: &[&str]) -> Setup<serde_json::Value> {
        let full = self.args(args);
        command_json(
            &self.program,
            &full.iter().map(String::as_str).collect::<Vec<_>>(),
        )
        .await
    }
}
/// Run the host's Tailscale CLI.
///
/// `TAILSCALE_BE_CLI=1` is required on macOS: the Tailscale app's binary
/// decides from its launch context whether it is the CLI or the menu-bar app.
/// Started by a process that launchd owns (the Cinema LaunchAgent), it takes
/// the GUI path, prints "The Tailscale GUI failed to start" on stdout and
/// exits 0, so every observation failed as unreadable output. The variable
/// is the app's documented CLI switch and is ignored by other platforms' CLI.
async fn command(program: &Path, args: &[&str]) -> Setup<Vec<u8>> {
    command_with_env(
        program,
        args,
        Duration::from_secs(8),
        TAILSCALE_CLI,
        LIMIT,
        SetupState::Unavailable,
    )
    .await
}
/// A Tailscale change (`serve`). Its unexplained refusal is the host denying
/// Cinema the change, as before; read-only observations do not assume that.
async fn command_mutation(program: &Path, args: &[&str]) -> Setup<Vec<u8>> {
    command_with_env(
        program,
        args,
        Duration::from_secs(8),
        TAILSCALE_CLI,
        LIMIT,
        SetupState::PermissionRequired,
    )
    .await
}
const TAILSCALE_CLI: &[(&str, &str)] = &[("TAILSCALE_BE_CLI", "1")];

#[cfg(any(target_os = "macos", test))]
async fn command_with_timeout(program: &Path, args: &[&str], deadline: Duration) -> Setup<Vec<u8>> {
    command_with_env(program, args, deadline, &[], LIMIT, SetupState::Unavailable).await
}

fn invocation(program: &Path, args: &[&str]) -> String {
    let name = program
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| {
            if name.eq_ignore_ascii_case("tailscale") || name.eq_ignore_ascii_case("tailscale.exe")
            {
                "tailscale"
            } else {
                name
            }
        })
        .unwrap_or("host tool");
    std::iter::once(name)
        .chain(args.iter().copied())
        .collect::<Vec<_>>()
        .join(" ")
}

async fn command_with_env(
    program: &Path,
    args: &[&str],
    deadline: Duration,
    env: &[(&str, &str)],
    max_output: usize,
    refusal: SetupState,
) -> Setup<Vec<u8>> {
    let mut process = tokio::process::Command::new(program);
    process.args(args);
    for (key, value) in env {
        process.env(key, value);
    }
    // Bounded and link-free like the tool's own words: the fixed Tailscale
    // arguments carry nothing secret, and a test or future caller's may.
    let shown = excerpt(invocation(program, args).as_bytes());
    // Host tooling keeps its existing user/IPC environment. The shared owner
    // isolates its process group and reaps it before timeout/cancellation returns.
    let output = plurx_core::process::bounded::output_command_inherited_env(
        &mut process,
        deadline,
        max_output + 1,
        crate::process_control::ChildWork::background("private sharing host setup"),
    )
    .await
    .map_err(|error| match error.kind() {
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound => Failure::new(
            SetupState::PermissionRequired,
            format!("`{shown}` could not be started ({}).", error.kind()),
        ),
        std::io::ErrorKind::TimedOut => Failure::new(
            SetupState::Unavailable,
            format!("`{shown}` did not answer within {} s.", deadline.as_secs()),
        ),
        kind => Failure::new(
            SetupState::Unavailable,
            format!("`{shown}` could not be run ({kind})."),
        ),
    })?;
    if output.stdout.len() > max_output {
        return Err(Failure::new(
            SetupState::Unavailable,
            format!("`{shown}` printed more output than Cinema accepts."),
        ));
    }
    if !output.status.success() {
        let said = excerpt(if output.stderr.is_empty() {
            &output.stdout
        } else {
            &output.stderr
        });
        // Classify on everything the tool said, not only the line shown.
        let lower = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase()
            + "\n"
            + &String::from_utf8_lossy(&output.stdout).to_ascii_lowercase();
        let state = if lower.contains("access denied")
            || lower.contains("permission denied")
            || lower.contains("not permitted")
            || lower.contains("operator")
        {
            SetupState::PermissionRequired
        } else if lower.contains("logged out")
            || lower.contains("not logged in")
            || lower.contains("needslogin")
            || lower.contains("log in")
        {
            SetupState::SignInRequired
        } else {
            refusal
        };
        let status = output
            .status
            .code()
            .map_or_else(|| "a signal".to_owned(), |code| format!("status {code}"));
        return Err(Failure::new(
            state,
            if said.is_empty() {
                format!("`{shown}` exited with {status}.")
            } else {
                format!("`{shown}` exited with {status}: {said}")
            },
        ));
    }
    Ok(output.stdout)
}
async fn command_json(program: &Path, args: &[&str]) -> Setup<serde_json::Value> {
    let output = command(program, args).await?;
    serde_json::from_slice(&output).map_err(|_| {
        let said = excerpt(&output);
        Failure::new(
            SetupState::Unavailable,
            if said.is_empty() {
                format!(
                    "`{}` printed nothing Cinema could read.",
                    invocation(program, args)
                )
            } else {
                format!(
                    "`{}` did not answer with status information. It printed: {said}",
                    invocation(program, args)
                )
            },
        )
    })
}
fn host_address(status: &serde_json::Value) -> Setup<HostAddress> {
    if status["BackendState"] != "Running" {
        let backend = bounded_label(status["BackendState"].as_str());
        return Err(Failure::new(
            if backend.as_deref() == Some("Stopped") {
                SetupState::Unavailable
            } else {
                SetupState::SignInRequired
            },
            match backend {
                Some(backend) => format!("Tailscale reports its state as {backend}, not Running."),
                None => "Tailscale did not report a running state.".to_owned(),
            },
        ));
    }
    let self_node = &status["Self"];
    let ips: Vec<IpAddr> =
        serde_json::from_value(self_node["TailscaleIPs"].clone()).map_err(|_| {
            Failure::new(
                SetupState::Unavailable,
                "Tailscale reported no addresses for this machine.",
            )
        })?;
    let ipv4 = ips
        .iter()
        .find_map(|ip| match ip {
            IpAddr::V4(ip) if is_tailnet_address((*ip).into()) => Some(*ip),
            _ => None,
        })
        .ok_or_else(|| {
            Failure::new(
                SetupState::Unavailable,
                "Tailscale reported no private 100.x IPv4 address for this machine.",
            )
        })?;
    let ipv6 = ips.iter().find_map(|ip| match ip {
        IpAddr::V6(ip) if is_tailnet_address((*ip).into()) => Some(*ip),
        _ => None,
    });
    let ts_fqdn = self_node["DNSName"]
        .as_str()
        .ok_or_else(|| {
            Failure::new(
                SetupState::Unavailable,
                "Tailscale reported no machine name (MagicDNS name) for this machine.",
            )
        })?
        .trim_end_matches('.')
        .to_owned();
    // The signed-in account. Personal tailnets are named after the account;
    // a device share must be accepted by exactly this login to reach a peer.
    let login_name = self_node["UserID"]
        .as_u64()
        .map(|id| id.to_string())
        .or_else(|| self_node["UserID"].as_str().map(str::to_owned))
        .and_then(|id| bounded_label(status["User"][id.as_str()]["LoginName"].as_str()));
    let tailnet = bounded_label(status["CurrentTailnet"]["MagicDNSSuffix"].as_str())
        .or_else(|| bounded_label(status["CurrentTailnet"]["Name"].as_str()));
    let address = HostAddress {
        ipv4,
        ipv6,
        ts_fqdn,
        tailscale_online: self_node.get("Online").and_then(serde_json::Value::as_bool),
        login_name,
        tailnet,
    };
    address.endpoint("0".repeat(64)).map_err(|state| {
        Failure::new(
            state,
            format!(
                "Tailscale's machine name {} is not a private Tailnet name Cinema can publish.",
                address.ts_fqdn
            ),
        )
    })?;
    Ok(address)
}
const SWITCH_UNREADABLE: &str = "The saved sharing switch could not be read from the store.";
const MARKER_UNWRITABLE: &str =
    "Cinema could not update its record of the private forward it owns in its data directory.";
fn conflict(config: &serde_json::Value) -> Failure {
    let current = config
        .get("TCP")
        .and_then(|v| v.get(PORT.to_string()))
        .and_then(|rule| rule.get("TCPForward"))
        .and_then(serde_json::Value::as_str)
        .and_then(|target| bounded_label(Some(target)));
    Failure::new(
        SetupState::PortConflict,
        match current {
            Some(target) => format!("Tailscale Serve already forwards port {PORT} to {target}, not to Cinema's listener at {TARGET}."),
            None => format!("Port {PORT} already has a Tailscale Serve, foreground or Funnel rule that Cinema does not own."),
        },
    )
}
/// A peer this host's Tailscale can currently reach, from its own netmap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VisiblePeer {
    pub dns_name: String,
    pub online: Option<bool>,
    /// False for a sharee node: the other owner's device, present only so it
    /// can connect in after this host was shared to them. It cannot be
    /// dialled (observed on a real cross-account pair: the source appeared
    /// as `device-of-shared-to-user` with `ShareeNode: true`).
    pub dialable: bool,
}
/// The peers this Cinema's Tailscale can see, keyed by Tailscale IP: the
/// host's, or with `own_node` that node's control socket. `None` means
/// nothing could be observed (a missing CLI, or Tailscale not running), never
/// that no peer is visible.
pub(crate) async fn visible_peers(
    own_node: Option<PathBuf>,
) -> Option<std::collections::HashMap<IpAddr, VisiblePeer>> {
    let cli = match own_node {
        Some(socket) => Cli::own(&crate::sharing_node::bundled_program("tailscale")?, socket),
        None => Cli::host(&tailscale_program().ok()?),
    };
    let args = cli.args(&["status", "--json"]);
    let output = command_with_env(
        &cli.program,
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        Duration::from_secs(3),
        TAILSCALE_CLI,
        // A full netmap runs to about 1.5 KiB a peer; large tailnets must
        // not silently lose the visibility answer.
        8 * 1024 * 1024,
        SetupState::Unavailable,
    )
    .await
    .ok()?;
    parse_visible_peers(&serde_json::from_slice(&output).ok()?)
}
fn parse_visible_peers(
    status: &serde_json::Value,
) -> Option<std::collections::HashMap<IpAddr, VisiblePeer>> {
    if status["BackendState"] != "Running" {
        return None;
    }
    let mut visible = std::collections::HashMap::new();
    let peers = match &status["Peer"] {
        serde_json::Value::Null => return Some(visible),
        serde_json::Value::Object(peers) => peers,
        _ => return None,
    };
    for peer in peers.values() {
        let Ok(ips) = serde_json::from_value::<Vec<IpAddr>>(peer["TailscaleIPs"].clone()) else {
            continue;
        };
        let row = VisiblePeer {
            dns_name: bounded_label(peer["DNSName"].as_str().map(|n| n.trim_end_matches('.')))
                .unwrap_or_default(),
            online: peer["Online"].as_bool(),
            dialable: peer["ShareeNode"] != true,
        };
        for ip in ips {
            // A dialable entry for the same address always wins.
            match visible.get(&ip) {
                Some(VisiblePeer { dialable: true, .. }) => {}
                _ => {
                    visible.insert(ip, row.clone());
                }
            }
        }
    }
    Some(visible)
}
#[derive(Debug, PartialEq, Eq)]
enum ServeRule {
    Missing,
    Ours,
    Conflict,
}
fn serve_rule(config: &serde_json::Value) -> ServeRule {
    // Never adopt a public forward or a foreground rule we do not own.
    if config
        .get("Foreground")
        .and_then(|v| v.as_object())
        .is_some_and(|v| {
            v.values().any(|foreground| {
                foreground
                    .get("TCP")
                    .and_then(|tcp| tcp.get("32443"))
                    .is_some()
            })
        })
        || config
            .get("AllowFunnel")
            .and_then(|v| v.as_object())
            .is_some_and(|v| v.iter().any(|(k, v)| k.ends_with(":32443") && v == true))
    {
        return ServeRule::Conflict;
    }
    let Some(rule) = config.get("TCP").and_then(|v| v.get(PORT.to_string())) else {
        return ServeRule::Missing;
    };
    if rule == &serde_json::json!({"TCPForward": TARGET}) {
        ServeRule::Ours
    } else {
        ServeRule::Conflict
    }
}
async fn native_setup(
    directory: &Path,
    enabled: bool,
    state: &AppState,
    discovered: &mut Option<HostAddress>,
    managed: bool,
) -> Setup<Option<HostAddress>> {
    let marker = directory.join("serve-owned.json");
    if !enabled && (!managed || !marker.exists()) {
        return Ok(None);
    }
    let program = tailscale_program().map_err(|state| {
        Failure::new(
            state,
            "No Tailscale command-line tool was found in its standard install locations.",
        )
    })?;
    native_setup_with_program(
        directory,
        enabled,
        Some(state.store.as_ref()),
        discovered,
        managed,
        &Cli::host(&program),
    )
    .await
}

/// The saved switch still says `enabled`, read again before a host change.
async fn unchanged(store: Option<&dyn plurx_core::store::Store>, enabled: bool) -> Setup<()> {
    let Some(store) = store else { return Ok(()) };
    if crate::sharing::enabled(store)
        .await
        .map_err(|_| Failure::new(SetupState::Unavailable, SWITCH_UNREADABLE))?
        == enabled
    {
        Ok(())
    } else {
        Err(SetupState::Pending.into())
    }
}
async fn native_setup_with_program(
    directory: &Path,
    enabled: bool,
    // `None` when the rule goes although sharing stays on: its address was
    // retired, so the saved switch has no say.
    store: Option<&dyn plurx_core::store::Store>,
    discovered: &mut Option<HostAddress>,
    managed: bool,
    cli: &Cli,
) -> Setup<Option<HostAddress>> {
    let marker = directory.join("serve-owned.json");
    if !enabled && (!managed || !marker.exists()) {
        return Ok(None);
    }
    let address = if enabled {
        Some(host_address(
            &cli.json(&["status", "--json", "--peers=false"]).await?,
        )?)
    } else {
        None
    };
    discovered.clone_from(&address);
    let config = cli.json(&["serve", "status", "--json"]).await?;
    if !managed {
        return match serve_rule(&config) {
            ServeRule::Ours => Ok(address),
            ServeRule::Missing => Err(Failure::new(
                SetupState::NativeSetupRequired,
                format!("Tailscale Serve has no rule for port {PORT}. This Cinema was not started by its installed service, so it does not change host settings; on this machine run: tailscale serve --bg --tcp={PORT} tcp://{TARGET}"),
            )),
            ServeRule::Conflict => Err(conflict(&config)),
        };
    }
    let owned =
        read_json(&marker).is_ok_and(|v| v == serde_json::json!({"port":PORT,"target":TARGET}));
    match (enabled, serve_rule(&config), owned) {
        (true, ServeRule::Missing, _) => {
            unchanged(store, enabled).await?;
            // Persist the finite creation intent before crossing the host
            // boundary so a restart can finish or clean up this exact rule.
            write_json(&marker, &serde_json::json!({"port":PORT,"target":TARGET}))
                .map_err(|_| Failure::new(SetupState::Unavailable, MARKER_UNWRITABLE))?;
            cli.mutate(&["serve", "--bg", "--tcp=32443", "tcp://127.0.0.1:32444"])
                .await?;
            if serve_rule(&cli.json(&["serve", "status", "--json"]).await?) != ServeRule::Ours {
                return Err(Failure::new(
                    SetupState::Unavailable,
                    format!("Tailscale accepted the private forward for port {PORT}, but its Serve status does not show it."),
                ));
            }
        }
        (true, ServeRule::Conflict, _) | (false, ServeRule::Conflict, true) => {
            return Err(conflict(&config))
        }
        (false, ServeRule::Ours, true) => {
            unchanged(store, enabled).await?;
            cli.mutate(&["serve", "--tcp=32443", "off"]).await?;
            std::fs::remove_file(marker)
                .map_err(|_| Failure::new(SetupState::Unavailable, MARKER_UNWRITABLE))?;
        }
        (false, ServeRule::Missing, true) => {
            std::fs::remove_file(marker)
                .map_err(|_| Failure::new(SetupState::Unavailable, MARKER_UNWRITABLE))?;
        }
        _ => {}
    }
    Ok(address)
}
/// The published list with this server's address in it, or `None` when it
/// needs no change. `retiring` is the address this server had on its host's
/// Tailscale, which stays published beside the new one. `longer` says that every
/// member reads a list longer than earlier releases accept; until then this
/// server's address waits, and each pass asks again.
fn merge_endpoint(
    mut endpoints: Vec<Endpoint>,
    endpoint: Endpoint,
    retiring: Option<&str>,
    longer: bool,
) -> Result<Option<Vec<Endpoint>>, SetupState> {
    if let Some(existing) = endpoints.iter_mut().find(|e| {
        e.ts_fqdn == endpoint.ts_fqdn
            || (e.spki_sha256 == endpoint.spki_sha256 && retiring != Some(e.ts_fqdn.as_str()))
    }) {
        if existing.port != PORT || *existing == endpoint {
            return Ok(None);
        }
        *existing = endpoint;
    } else if longer || endpoints.len() < OLDER_CINEMA_ENDPOINTS {
        endpoints.push(endpoint);
    } else {
        return Ok(None);
    }
    validate_endpoints(&endpoints).map_err(|_| SetupState::Unavailable)?;
    Ok(Some(endpoints))
}
/// The replicated name of the address this server is retiring. Every member
/// reads it, so that no member puts that address in a new invitation.
fn retiring_key(node: &str) -> String {
    format!("{RETIRING_PREFIX}{node}")
}
pub(crate) const RETIRING_PREFIX: &str = "sharing.endpoint.retiring.";
pub(crate) async fn retiring(
    state: &AppState,
) -> Result<Option<String>, plurx_core::error::StoreError> {
    state.store.get_setting(&retiring_key(&state.node_id)).await
}
/// The addresses a new invitation carries: all but the retiring ones.
pub(crate) async fn invitation_endpoints(
    state: &AppState,
    endpoints: Vec<Endpoint>,
) -> Result<Vec<Endpoint>, plurx_core::error::StoreError> {
    let retiring = state.store.settings_with_prefix(RETIRING_PREFIX).await?;
    Ok(without_retiring(endpoints, |name| {
        retiring.iter().any(|(_, value)| value == name)
    }))
}
fn without_retiring(endpoints: Vec<Endpoint>, retiring: impl Fn(&str) -> bool) -> Vec<Endpoint> {
    let current: Vec<Endpoint> = endpoints
        .iter()
        .filter(|endpoint| !retiring(&endpoint.ts_fqdn))
        .cloned()
        .collect();
    // An old address reaches this Cinema; no address reaches nothing.
    if current.is_empty() {
        endpoints
    } else {
        current
    }
}
/// Remove `name` from the published list and forget that it was retiring.
pub(crate) async fn unpublish(state: &AppState, names: &[String]) -> Result<(), &'static str> {
    const AUTHORITY: &str = "sharing_authority_unavailable";
    if let Some(manifest) = state
        .store
        .sharing_endpoint_manifest()
        .await
        .map_err(|_| AUTHORITY)?
    {
        let kept: Vec<Endpoint> = manifest
            .endpoints
            .iter()
            .filter(|endpoint| !names.contains(&endpoint.ts_fqdn))
            .cloned()
            .collect();
        if kept.is_empty() {
            return Err("sharing_route_last_address");
        }
        if kept.len() != manifest.endpoints.len() {
            match state
                .store
                .set_sharing_endpoint_manifest(manifest.revision, kept)
                .await
                .map_err(|_| AUTHORITY)?
            {
                MutationOutcome::Applied => {}
                _ => return Err("sharing_generation_conflict"),
            }
        }
    }
    Ok(())
}
/// The administrator's choice of Tailscale for this server.
pub(crate) async fn choose_route(state: &AppState, own_node: bool) -> Result<(), &'static str> {
    if in_container(state) {
        return Err("sharing_route_container");
    }
    let _owner = state.sharing.own_node_lock.lock().await;
    let mut lifted = None;
    let programs = Programs {
        own_node: crate::sharing_node::available(),
        host: tailscale_program().is_ok(),
    };
    let result = apply_route(state, own_node, programs, &mut lifted).await;
    if let (Err(_), Some(name)) = (&result, lifted) {
        // The host stays retired, so its old shares must still end.
        crate::sharing_network::retire_device(state, &name).await?;
    }
    result
}
/// The Tailscale programs a choice can use on this computer.
#[derive(Clone, Copy)]
pub(crate) struct Programs {
    /// Cinema's own, installed with it.
    pub own_node: bool,
    /// The host's.
    pub host: bool,
}
pub(crate) async fn apply_route(
    state: &AppState,
    own_node: bool,
    programs: Programs,
    lifted: &mut Option<String>,
) -> Result<(), &'static str> {
    use crate::sharing_route::{Route, Saved};
    const STORAGE: &str = "sharing_route_storage_unavailable";
    const AUTHORITY: &str = "sharing_authority_unavailable";
    let (route, _) = state.sharing.route();
    if route
        == if own_node {
            Route::OwnNode
        } else {
            Route::Host
        }
    {
        return Ok(());
    }
    let saved = if own_node {
        if !programs.own_node {
            return Err("sharing_own_node_unavailable");
        }
        if route == Route::Unresolved && state.sharing.own_node_directory().join("state").exists() {
            // The node was in use before the choice became unreadable. The
            // host's address may be retired, so the host carries nothing.
            Saved::SWITCHED.joined()
        } else if route == Route::Unresolved && !state.sharing.host_directory().exists() {
            // The host's Tailscale never carried this server's sharing, so
            // it does not start to while the node joins.
            Saved::OWN
        } else {
            Saved::SWITCHED
        }
    } else {
        // Nothing waits for the host to be ready as a switch to the own node
        // does, so a host without Tailscale would only end sharing.
        if !programs.host {
            return Err("sharing_route_host_unavailable");
        }
        // This device is in use again: shares made from now on are live.
        *lifted = crate::sharing_network::unretire_device(state).await?;
        // The old address is still published when it was never retired: it
        // simply stays, and the own node's goes. Otherwise the host's
        // address replaces the own node's when it is published.
        if let Some(old) = retiring(state).await.map_err(|_| AUTHORITY)? {
            let manifest = state.store.sharing_endpoint_manifest().await;
            let endpoints = manifest
                .map_err(|_| AUTHORITY)?
                .map(|manifest| manifest.endpoints)
                .unwrap_or_default();
            let pin = endpoints
                .iter()
                .find(|endpoint| endpoint.ts_fqdn == old)
                .map(|endpoint| endpoint.spki_sha256.clone());
            let own: Vec<String> = endpoints
                .into_iter()
                .filter(|e| e.ts_fqdn != old && Some(&e.spki_sha256) == pin.as_ref())
                .map(|e| e.ts_fqdn)
                .collect();
            unpublish(state, &own).await?;
            state
                .store
                .delete_settings(&[&retiring_key(&state.node_id)])
                .await
                .map_err(|_| AUTHORITY)?;
        }
        Saved::HOST
    };
    let data = state.sharing.data_directory();
    if !own_node {
        crate::sharing_route::set_node_unused(data, true).map_err(|_| STORAGE)?;
    }
    crate::sharing_route::save(data, saved).map_err(|_| STORAGE)?;
    if own_node {
        // The saved choice already decides; the mark only matters without it.
        let _ = crate::sharing_route::set_node_unused(data, false);
    }
    state.sharing.set_route(saved);
    tracing::info!(route = ?saved.route(), "an administrator chose this server's sharing connection");
    Ok(())
}
/// Remove the Serve rule Cinema made on the host's Tailscale. Without a usable
/// host Tailscale the record of it stays, and a later pass tries again.
async fn remove_host_rule(directory: &Path) -> Setup<()> {
    let owned = directory.join("serve-owned.json");
    if !owned.exists() {
        return Ok(());
    }
    let Ok(program) = tailscale_program() else {
        return Ok(());
    };
    match native_setup_with_program(
        directory,
        false,
        None,
        &mut None,
        true,
        &Cli::host(&program),
    )
    .await
    {
        // Somebody replaced the rule: it is not Cinema's to remove.
        Err(error) if error.state == SetupState::PortConflict => std::fs::remove_file(&owned)
            .map_err(|_| {
                Failure::new(
                    SetupState::Unavailable,
                    "The record of the old forwarding rule could not be removed.",
                )
            }),
        other => other.map(|_| ()),
    }
}
/// End the host's old address after a switch: unpublish it, remove the Serve
/// rule Cinema made for it, and mark its device's shares for removal. Each
/// step can be repeated, so a failed retirement is finished by another try.
pub(crate) async fn retire_host_address(state: &AppState) -> Result<(), &'static str> {
    use crate::sharing_route::{Route, Saved};
    const AUTHORITY: &str = "sharing_authority_unavailable";
    let _owner = state.sharing.own_node_lock.lock().await;
    let (route, saved) = state.sharing.route();
    let Some(old) = retiring(state).await.map_err(|_| AUTHORITY)? else {
        return Err("sharing_route_nothing_to_retire");
    };
    if route != Route::OwnNode
        || saved.joining
        || state.sharing.status().host_setup.state != SetupState::Ready
    {
        return Err("sharing_route_not_ready");
    }
    unpublish(state, std::slice::from_ref(&old)).await?;
    let directory = state.sharing.host_directory();
    remove_host_rule(&directory).await.map_err(|error| {
        tracing::warn!(state = ?error.state, detail = %error.detail, "the host's old sharing forward could not be removed");
        "sharing_route_host_unavailable"
    })?;
    crate::sharing_network::retire_device(state, &old).await?;
    crate::sharing_route::save(state.sharing.data_directory(), Saved::OWN)
        .map_err(|_| "sharing_route_storage_unavailable")?;
    state.sharing.set_route(Saved::OWN);
    state
        .store
        .delete_settings(&[&retiring_key(&state.node_id)])
        .await
        .map_err(|_| AUTHORITY)?;
    tracing::info!(ts_fqdn = %old, "retired this server's address on its host's Tailscale");
    Ok(())
}
async fn publish_endpoint(state: &AppState, address: &HostAddress, from_host: bool) -> Setup<()> {
    let Some(certificate) = state.sharing.status().certificate else {
        return Err(Failure::new(
            SetupState::Pending,
            "Waiting for this node's sharing listener and certificate to start.",
        ));
    };
    let endpoint = address.endpoint(certificate.spki_sha256)?;
    let manifest = state.store.sharing_endpoint_manifest().await.map_err(|_| {
        Failure::new(
            SetupState::Unavailable,
            "This Cinema's published address list could not be read from the store.",
        )
    })?;
    let revision = manifest.as_ref().map_or(0, |m| m.revision);
    let published = manifest.map_or_else(Vec::new, |m| m.endpoints);
    let longer = published.len() < OLDER_CINEMA_ENDPOINTS
        || crate::sharing_handoff::every_member_records_its_address(state).await;
    let mut old = None;
    if from_host {
        let unsaved = |_| {
            Failure::new(
                SetupState::Unavailable,
                "This server's old address could not be kept in the store.",
            )
        };
        let recorded = retiring(state).await.map_err(unsaved)?;
        // The certificate is the same one, so this is the address the host's
        // Tailscale gave this server.
        old = recorded
            .clone()
            .or_else(|| replaced_address(&published, &endpoint));
        if old.is_some()
            && !longer
            && published.len() >= OLDER_CINEMA_ENDPOINTS
            && !published.iter().any(|e| e.ts_fqdn == endpoint.ts_fqdn)
        {
            return Err(Failure::new(SetupState::Unavailable, "The published address list has no room beside this server's old address until every server in this cluster runs this version of Cinema. Keep using this computer's Tailscale until then."));
        }
        // Recorded before the new address is published, so no pass can take
        // the old one for a stale address; and only once the new one fits, so
        // invitations never leave out this server's only address.
        if let (None, Some(old)) = (&recorded, &old) {
            state
                .store
                .put_setting(&retiring_key(&state.node_id), old)
                .await
                .map_err(unsaved)?;
        }
    }
    let Some(endpoints) =
        merge_endpoint(published, endpoint, old.as_deref(), longer).map_err(|state| {
            Failure::new(
                state,
                "This node's address could not be added to the published address list.",
            )
        })?
    else {
        return Ok(());
    };
    match state
        .store
        .set_sharing_endpoint_manifest(revision, endpoints)
        .await
        .map_err(|_| {
            Failure::new(
                SetupState::Unavailable,
                "This node's address could not be saved to the published address list.",
            )
        })? {
        MutationOutcome::Applied => {
            tracing::info!(
                ts_fqdn = %address.ts_fqdn,
                ipv4 = %address.ipv4,
                "sharing published this node's private address"
            );
            Ok(())
        }
        _ => Err(Failure::new(
            SetupState::Pending,
            "Another node changed the published address list at the same time; retrying.",
        )),
    }
}
fn replaced_address(published: &[Endpoint], new: &Endpoint) -> Option<String> {
    published
        .iter()
        .find(|e| e.spki_sha256 == new.spki_sha256 && e.ts_fqdn != new.ts_fqdn)
        .map(|e| e.ts_fqdn.clone())
}
/// What one own-node pass observed, beyond the setup result itself.
#[derive(Default)]
struct NodeSeen {
    sign_in_url: Option<String>,
    key_expiry: Option<String>,
    dialer: Option<plurx_core::sharing_tls::NodeSocket>,
}
/// How long a freshly started node may take to answer its control socket
/// before that counts as a failure rather than as starting.
const NODE_STARTUP: Duration = Duration::from_secs(20);
const EXPIRY_RETRY: Duration = Duration::from_secs(3600);
/// One reconciliation of Cinema's own node with the saved switch: run it, join
/// it, keep its Serve rule, and confirm its outbound port is its own.
async fn own_node_setup(
    state: &AppState,
    node: &mut crate::sharing_node::OwnNode,
    enabled: bool,
    discovered: &mut Option<HostAddress>,
    seen: &mut NodeSeen,
) -> Setup<Option<HostAddress>> {
    use crate::sharing_node::Running;
    if !enabled {
        // Offline while sharing is off; the device and its Serve rule stay
        // in the node's state for the next enable.
        node.settle().await;
        return Ok(None);
    }
    let running = node
        .ensure_running()
        .await
        .map_err(|detail| Failure::new(SetupState::Unavailable, detail))?;
    let program = crate::sharing_node::bundled_program("tailscale").ok_or_else(|| {
        Failure::new(
            SetupState::Unavailable,
            "This Cinema was installed without its built-in Tailscale (tailscale). Update Cinema.",
        )
    })?;
    let cli = Cli::own(&program, node.socket());
    let status = match cli.json(&["status", "--json", "--peers=false"]).await {
        Ok(status) => status,
        Err(_)
            if running == Running::Started
                || matches!(running, Running::Already { since } if since < NODE_STARTUP) =>
        {
            return Err(Failure::new(
                SetupState::Pending,
                "Cinema's own Tailscale node is starting.",
            ))
        }
        Err(error) => return Err(error),
    };
    match status["BackendState"].as_str() {
        Some("Running") => {}
        // A node restarted from saved state reports NoState briefly before
        // it reconnects as itself: joining then would waste an auth key.
        Some("NoState")
            if running == Running::Started
                || matches!(running, Running::Already { since } if since < NODE_STARTUP) =>
        {
            return Err(Failure::new(
                SetupState::Pending,
                "Cinema's own Tailscale node is starting.",
            ))
        }
        Some("NeedsLogin" | "NoState") => return join(state, node, &cli, &status, seen).await,
        Some("NeedsMachineAuth") => {
            return Err(Failure::new(
                SetupState::NodeSignInRequired,
                "A tailnet admin must approve Cinema's device in the Tailscale admin console.",
            ))
        }
        Some("Starting") => {
            return Err(Failure::new(
                SetupState::Pending,
                "Cinema's own Tailscale node is connecting.",
            ))
        }
        other => {
            return Err(Failure::new(
                SetupState::Unavailable,
                format!(
                    "Cinema's own Tailscale node reports its state as {}.",
                    bounded_label(other).unwrap_or_else(|| "unknown".into())
                ),
            ))
        }
    }
    if let Some(health) = locked_out(&status) {
        return Err(Failure::new(SetupState::TailnetLocked, health));
    }
    seen.key_expiry = bounded_label(status["Self"]["KeyExpiry"].as_str());
    remember_device(state, node, &status, seen).await;
    let address = native_setup_with_program(
        node.directory(),
        true,
        Some(state.store.as_ref()),
        discovered,
        true,
        &cli,
    )
    .await?;
    seen.dialer = node.dialer();
    if seen.dialer.is_none() {
        return Err(Failure::new(
            SetupState::Unavailable,
            "Another process answers for Cinema's own Tailscale node.",
        ));
    }
    Ok(address)
}
/// Tailnet Lock refuses an unsigned node; tailscaled says so in its health.
fn locked_out(status: &serde_json::Value) -> Option<String> {
    status["Health"]
        .as_array()?
        .iter()
        .filter_map(serde_json::Value::as_str)
        .find(|message| message.to_ascii_lowercase().contains("locked out"))
        .map(|message| excerpt(message.as_bytes()))
}
/// Sign the node in: with a single-use key minted from the saved API key (on
/// this node, or by the cluster node that holds it), or, with no key anywhere
/// in the cluster, by starting an interactive sign-in whose link is shown to
/// administrators.
async fn join(
    state: &AppState,
    node: &mut crate::sharing_node::OwnNode,
    cli: &Cli,
    status: &serde_json::Value,
    seen: &mut NodeSeen,
) -> Setup<Option<HostAddress>> {
    let hostname = format!(
        "--hostname={}",
        crate::sharing_node::hostname(&state.server_name, &state.node_id)
    );
    if node
        .join_after
        .is_some_and(|after| std::time::Instant::now() < after)
    {
        return Err(Failure::new(
            SetupState::Pending,
            "Cinema's own Tailscale node could not join; it tries again shortly.",
        ));
    }
    match crate::sharing_handoff::join_key(state).await {
        Ok(key) => {
            let path = node.directory().join("join-key");
            // A key left by an interrupted join is single-use and expired.
            let _ = std::fs::remove_file(&path);
            write_secret(&path, key.expose()).map_err(|_| {
                Failure::new(
                    SetupState::Unavailable,
                    "Cinema could not hand its sign-in key to its own Tailscale node.",
                )
            })?;
            let result = cli
                .mutate(&[
                    "up",
                    &format!("--auth-key=file:{}", path.display()),
                    &hostname,
                    "--timeout=6s",
                ])
                .await;
            let removed = std::fs::remove_file(&path);
            if result.is_err() {
                node.join_after = Some(std::time::Instant::now() + node.join_backoff);
                node.join_backoff = (node.join_backoff * 2).min(crate::sharing_node::JOIN_RETRY_MAX);
            } else {
                node.join_after = None;
                node.join_backoff = crate::sharing_node::JOIN_RETRY_MIN;
            }
            result?;
            removed.map_err(|_| {
                Failure::new(
                    SetupState::Unavailable,
                    "Cinema could not remove its used sign-in key.",
                )
            })?;
            tracing::info!("Cinema's own Tailscale node joined the tailnet");
            Err(Failure::new(
                SetupState::Pending,
                "Cinema's own Tailscale node joined; finishing setup.",
            ))
        }
        Err("sharing_network_authorization_required") => {
            let mut link = sign_in_link(status);
            if link.is_none() {
                // Waits at most two seconds: long enough for tailscaled to
                // start the login and publish its link, which status reads.
                let _ = cli.run(&["up", &hostname, "--timeout=2s"]).await;
                link = sign_in_link(&cli.json(&["status", "--json", "--peers=false"]).await?);
            }
            seen.sign_in_url = link;
            Err(SetupState::NodeSignInRequired.into())
        }
        Err(code) => Err(Failure::new(
            SetupState::NodeSignInRequired,
            format!("Tailscale did not issue a sign-in key for Cinema's device ({code}). Check the API key saved under Private network."),
        )),
    }
}
fn sign_in_link(status: &serde_json::Value) -> Option<String> {
    status["AuthURL"]
        .as_str()
        .filter(|url| url.starts_with("https://login.tailscale.com/") && url.len() <= 512)
        .filter(|url| !url.chars().any(|c| c.is_whitespace() || c.is_control()))
        .map(str::to_owned)
}
/// A private file that exists only for one `tailscale up`.
fn write_secret(path: &Path, value: &str) -> std::io::Result<()> {
    use std::io::Write;
    let _ = std::fs::remove_file(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(value.as_bytes())?;
    file.sync_all()
}
/// Record the device ID (removal needs it) and, once, disable key expiry for
/// this device so it outlives the saved API key. A refusal is retried hourly;
/// the expiry date stays visible meanwhile.
async fn remember_device(
    state: &AppState,
    node: &mut crate::sharing_node::OwnNode,
    status: &serde_json::Value,
    seen: &NodeSeen,
) {
    let Some(device) = status["Self"]["ID"].as_str().map(str::to_owned) else {
        return;
    };
    let path = node.directory().join("device.json");
    let recorded = read_json(&path).ok();
    if recorded.as_ref().and_then(|v| v["device"].as_str()) != Some(device.as_str()) {
        // A different device ID under the same state means this data
        // directory was restored or copied: report it once.
        if let Some(previous) = recorded.as_ref().and_then(|v| v["device"].as_str()) {
            tracing::warn!(%previous, %device, "Cinema's own Tailscale node now has a different device ID; was its data directory restored elsewhere?");
        }
        if write_json(
            &path,
            &serde_json::json!({"device": device, "expiry_disabled": false}),
        )
        .is_err()
        {
            return;
        }
    }
    // Tailscale reports an expiry only while one is set, so an expiry an
    // admin turned back on is turned off again (at most hourly).
    let disabled = seen.key_expiry.is_none();
    if disabled
        || node
            .expiry_attempt
            .is_some_and(|at| at.elapsed() < EXPIRY_RETRY)
    {
        return;
    }
    node.expiry_attempt = Some(std::time::Instant::now());
    match crate::sharing_handoff::keep_device(state, &device).await {
        Ok(()) => {
            tracing::info!("key expiry disabled for Cinema's own Tailscale device");
            let _ = write_json(
                &path,
                &serde_json::json!({"device": device, "expiry_disabled": true}),
            );
        }
        Err(code) => {
            tracing::warn!(%code, "could not disable key expiry for Cinema's own Tailscale device; it must be signed in again when its key expires")
        }
    }
}
/// Whether an earlier release's host sharing component is still in place.
/// Only its own traces count: the guard setting its installer wrote, or its
/// worker's report. The bridge profile alone does not, because administrators
/// also set it by hand and `scripts/uninstall-sharing-host` cannot remove that.
fn legacy_host_component(
    network: &plurx_core::config::SharingNetworkConfig,
    host_directory: &Path,
) -> bool {
    network.require_host_egress_guard || host_directory.join("report.json").exists()
}
fn in_container(state: &AppState) -> bool {
    state.sharing.network.listener_profile == SharingListenerProfile::DockerBridge
        || Path::new("/.dockerenv").exists()
        || Path::new("/run/.containerenv").exists()
}
/// Before any sharing dial can happen, decide which Tailscale carries this
/// server's sharing. A choice that cannot be read dials nothing.
pub(crate) fn claim_route(state: &AppState) {
    let container = in_container(state);
    if container {
        crate::sharing_node::runs_in_image();
    }
    let defaults = plurx_core::config::SharingNetworkConfig::default();
    let network = &state.sharing.network;
    let install = crate::sharing_route::Install {
        container,
        bundled: crate::sharing_node::available(),
        configured: network.bind != defaults.bind || network.egress != defaults.egress,
    };
    match crate::sharing_route::resolve(state.sharing.data_directory(), install) {
        Ok(saved) => {
            tracing::info!(route = ?saved.route(), bundled = install.bundled, "sharing route selected");
            state.sharing.set_route(saved);
        }
        Err(error) => {
            tracing::error!(%error, "this server's saved sharing route could not be read; nothing is dialled until an administrator chooses one");
            state.sharing.route_unresolved();
        }
    }
}
/// One pass over the host's Tailscale, as every direct install did before the
/// built-in node, and as a switch still does until that node is ready.
async fn host_pass(
    state: &AppState,
    shutdown: &CancellationToken,
    enabled: bool,
    managed: bool,
    discovered: &mut Option<HostAddress>,
) -> Setup<Option<HostAddress>> {
    let directory = state.sharing.host_directory();
    if private_directory(&directory).is_err() {
        return Err(Failure::new(
            SetupState::Unavailable,
            "Cinema's private sharing-host directory is missing or has unsafe permissions.",
        ));
    }
    if enabled && state.sharing.network.bind.to_string() != TARGET {
        return Err(Failure::new(
            SetupState::NativeSetupRequired,
            format!(
                "Cinema's sharing listener is configured at {}; automatic native setup forwards only to {TARGET}.",
                state.sharing.network.bind
            ),
        ));
    }
    // Signal the child owner and await settlement; dropping this
    // future on shutdown would skip its confirmed reap path.
    plurx_core::process::bounded::cancellable(
        shutdown.clone(),
        native_setup(&directory, enabled, state, discovered, managed),
    )
    .await
}
async fn own_node_pass(
    state: &AppState,
    shutdown: &CancellationToken,
    node: &mut crate::sharing_node::OwnNode,
    enabled: bool,
    discovered: &mut Option<HostAddress>,
    seen: &mut NodeSeen,
) -> Setup<Option<HostAddress>> {
    if enabled
        && !matches!(
            state.sharing.network.bind.to_string().as_str(),
            TARGET | "0.0.0.0:32444"
        )
    {
        return Err(Failure::new(
            SetupState::NativeSetupRequired,
            format!(
                "Cinema's sharing listener is configured at {}; its own Tailscale node forwards only to {TARGET}.",
                state.sharing.network.bind
            ),
        ));
    }
    plurx_core::process::bounded::cancellable(
        shutdown.clone(),
        own_node_setup(state, node, enabled, discovered, seen),
    )
    .await
}
pub(crate) async fn run(state: AppState, shutdown: CancellationToken, native_managed: bool) {
    use crate::sharing_route::Route;
    let container = in_container(&state);
    #[cfg(target_os = "macos")]
    let native_managed = native_managed
        || (!container
            && plurx_core::process::bounded::cancellable(shutdown.clone(), async {
                Ok::<_, SetupState>(legacy_native_service().await)
            })
            .await
            .unwrap_or(false));
    let mut node = crate::sharing_node::OwnNode::new(state.sharing.own_node_directory());
    let directory = state.sharing.host_directory();
    if container {
        // An earlier release's host worker acts only on a fresh request from
        // this directory; with none, it stops changing anything.
        let _ = std::fs::remove_file(directory.join("request.json"));
    }
    state.sharing.observe_native_host(!container);
    let legacy = container && legacy_host_component(&state.sharing.network, &directory);
    if legacy {
        tracing::warn!("an earlier release's sharing host component is still installed; run scripts/uninstall-sharing-host on the Docker host");
    }
    let mut last_setup: Option<(Route, SetupState, String)> = None;
    loop {
        if shutdown.is_cancelled() {
            node.stop();
            return;
        }
        // Held for the whole pass: a switch, a retirement or the device's
        // removal happens between two passes, never inside one.
        let owner = state.sharing.own_node_lock.lock().await;
        let (route, saved) = state.sharing.route();
        if let Ok(enabled) = crate::sharing::enabled(state.store.as_ref()).await {
            let mut discovered = None;
            let mut seen = NodeSeen::default();
            // While a switch waits for Cinema's own node, the host keeps
            // carrying sharing exactly as before.
            // The old address keeps its Serve rule until it is retired, and
            // loses it like any other while sharing is off.
            let mut carried = None;
            let old = if saved.from_host {
                retiring(&state).await
            } else {
                Ok(None)
            };
            if route == Route::OwnNode && !saved.joining && !container && matches!(old, Ok(None)) {
                // No host address is published, so no rule may lead there. A
                // switch from a host that never published one leaves a rule.
                let _ = remove_host_rule(&directory).await;
            }
            let old = old.ok().flatten();
            if route == Route::OwnNode
                && saved.from_host
                && (saved.joining || !enabled || old.is_some())
            {
                let mut seen = None;
                // As on the host route, an address whose inbound side is not
                // ready still carries what this server dials.
                carried = host_pass(&state, &shutdown, enabled, native_managed, &mut seen)
                    .await
                    .ok()
                    .flatten()
                    .or(seen);
            }
            let result: Setup<Option<HostAddress>> = match route {
                Route::Unresolved => {
                    node.settle().await;
                    Err(Failure::new(
                        SetupState::Unavailable,
                        "This server's saved sharing connection could not be read. Choose it again under Sharing.",
                    ))
                }
                Route::Host => {
                    node.settle().await;
                    host_pass(&state, &shutdown, enabled, native_managed, &mut discovered).await
                }
                Route::OwnNode => {
                    own_node_pass(
                        &state,
                        &shutdown,
                        &mut node,
                        enabled,
                        &mut discovered,
                        &mut seen,
                    )
                    .await
                }
            };
            let observed = match &result {
                Ok(Some(address)) => Some(address.clone()),
                _ => discovered.clone(),
            };
            let (setup, detail, address) = match result {
                Ok(Some(address)) if enabled => {
                    match publish_endpoint(&state, &address, saved.from_host).await {
                        Ok(()) => (SetupState::Ready, String::new(), Some(address)),
                        Err(error) => (error.state, error.detail, Some(address)),
                    }
                }
                Ok(_) => (SetupState::Disabled, String::new(), None),
                Err(error) => (error.state, error.detail, discovered),
            };
            crate::sharing_handoff::record_address(
                &state,
                address
                    .as_ref()
                    .filter(|_| setup == SetupState::Ready)
                    .map(|address| address.ts_fqdn.as_str()),
            )
            .await;
            let mut joining = saved.joining;
            if joining && setup == SetupState::Ready {
                let joined = saved.joined();
                match crate::sharing_route::save(state.sharing.data_directory(), joined) {
                    Ok(()) => {
                        joining = false;
                        state.sharing.set_route(joined);
                        tracing::info!("sharing moved to Cinema's own Tailscale node");
                    }
                    Err(error) => {
                        tracing::warn!(%error, "the finished sharing switch could not be saved; retrying")
                    }
                }
            }
            let changed = last_setup.as_ref().is_none_or(|(before, state, text)| {
                *before != route || *state != setup || *text != detail
            });
            if changed {
                let account = observed
                    .as_ref()
                    .and_then(|a| a.identity().login_name)
                    .unwrap_or_default();
                if matches!(
                    setup,
                    SetupState::Ready | SetupState::Disabled | SetupState::Pending
                ) {
                    tracing::info!(?route, native_managed, ?setup, %detail, %account, "sharing host setup changed");
                } else {
                    tracing::warn!(?route, native_managed, ?setup, %detail, %account, "sharing host setup needs attention");
                }
                last_setup = Some((route, setup, detail.clone()));
            }
            let mut observation = setup.status();
            observation.detail = detail;
            observation.tailscale_online = observed.as_ref().and_then(|a| a.tailscale_online);
            observation.tailscale = observed.as_ref().map(HostAddress::identity);
            observation.own_node = route == Route::OwnNode;
            observation.container = container;
            observation.route = Some(route);
            observation.switching = joining;
            observation.own_node_available = crate::sharing_node::available();
            observation.own_node_kept = route == Route::Host
                && !container
                && state.sharing.own_node_directory().join("state").exists();
            if route == Route::OwnNode && !container {
                // Read again: this pass may have published the new address.
                // Without `from_host` a retirement stopped before its last
                // step, and the page must still offer to finish it.
                observation.retiring = retiring(&state).await.ok().flatten().or(old);
            }
            observation.legacy_host_component = legacy;
            observation.sign_in_url = seen.sign_in_url;
            observation.key_expiry = seen.key_expiry;
            // Published only after the node is ready and its socket was
            // checked, and only once it carries sharing.
            let dialer = (setup == SetupState::Ready && !joining)
                .then_some(seen.dialer)
                .flatten();
            let source = if joining { carried } else { address };
            state.sharing.observe_host_setup(
                observation,
                source.map(|address| IpAddr::V4(address.ipv4)),
                dialer,
            );
        } else {
            let mut observation = SetupState::Unavailable.status();
            observation.detail = SWITCH_UNREADABLE.into();
            observation.own_node = route == Route::OwnNode;
            observation.container = container;
            observation.route = Some(route);
            state.sharing.observe_host_setup(observation, None, None);
        }
        drop(owner);
        tokio::select! { () = shutdown.cancelled() => {
            node.stop();
            return;
        }, () = tokio::time::sleep(POLL) => {} }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_copy_publishes_and_replaces_bounded_payloads_in_the_held_directory() {
        use plurx_core::fs_secure::SecureDirectory;

        let root = tempfile::tempdir().expect("private copy fixture");
        let parent = SecureDirectory::open(root.path())
            .await
            .expect("payload parent");
        let payload = parent
            .create_child_directory("payload")
            .await
            .expect("payload");
        for bytes in [b"initial".as_slice(), b"next"] {
            payload
                .atomic_write_child_with_commit("init.mp4", bytes, |publish| publish())
                .await
                .expect("commit copy init");
            assert_eq!(
                std::fs::read(root.path().join("payload/init.mp4")).expect("read committed init"),
                bytes
            );
        }
        payload
            .create_new_child("staged", b"pending")
            .await
            .expect("stage second copy");
        assert!(!payload
            .rename_child_noreplace("staged", "init.mp4")
            .await
            .expect("preserve winner"));
        assert_eq!(
            std::fs::read(root.path().join("payload/init.mp4")).expect("retained init"),
            b"next"
        );
    }

    #[cfg(windows)]
    #[test]
    fn private_startup_files_and_directories_can_be_hardened_and_reopened() {
        use plurx_core::fs_secure::{harden_private_path_blocking, open_read_nofollow_blocking};
        use std::io::Read;

        let root = tempfile::tempdir().expect("fixture root");
        let directory = root.path().join("service");
        std::fs::create_dir(&directory).expect("create service directory");
        harden_private_path_blocking(&directory, true).expect("protect directory");

        let path = directory.join("startup.dat");
        std::fs::write(&path, b"fixture").expect("create startup file");
        // Startup repeats this on each reopen, including an already private file.
        for _ in 0..2 {
            harden_private_path_blocking(&path, false).expect("protect file");
            let mut file = open_read_nofollow_blocking(&path).expect("reopen file");
            let mut content = Vec::new();
            file.read_to_end(&mut content).expect("read fixture");
            assert_eq!(content, b"fixture");
        }
    }

    #[cfg(unix)]
    #[test]
    fn legacy_launchd_identity_requires_exact_process_and_owned_registration() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let directory = tempfile::tempdir().expect("fixture");
        let program = directory.path().join("plurxd");
        let registration = directory.path().join("com.plurx.plurxd.plist");
        std::fs::write(&program, b"fixture").expect("program");
        std::fs::write(&registration, b"fixture registration").expect("registration");
        for file in [&program, &registration] {
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))
                .expect("private fixture");
        }
        let uid = std::fs::metadata(&registration).expect("metadata").uid();
        let service = "gui/501/com.plurx.plurxd";
        let fixture = format!(
            "{service} = {{\n\tpath = {}\n\tprogram = {}\n\tpid = 42\n}}\n",
            registration.display(),
            program.display()
        );
        let matches = |output: &str, pid, executable: &Path, owner| {
            legacy_service_matches(
                output.as_bytes(),
                service,
                pid,
                executable,
                &registration,
                owner,
            )
        };
        assert_eq!(matches(&fixture, 42, &program, uid), uid != 0);
        assert!(!matches(&fixture, 43, &program, uid));
        assert!(!matches(&fixture, 42, &registration, uid));
        assert!(!matches(&fixture, 42, &program, uid.saturating_add(1)));
        for bad in [
            fixture.replace("\tpid = 42", "\targuments = {\n\t\tpid = 42\n\t}"),
            fixture.replace("\tpid = 42", "\tpid = 42\n\tpid = 43"),
            fixture.replace("\tpid = 42", "\tpid = invalid"),
            fixture.replace("\tpath = ", "\t\tpath = "),
            fixture.replace("gui/501/", "gui/502/"),
            fixture.trim_end_matches("}\n").to_owned(),
        ] {
            assert!(
                !matches(&bad, 42, &program, uid),
                "accepted malformed registration"
            );
        }
        std::fs::set_permissions(&registration, std::fs::Permissions::from_mode(0o666))
            .expect("unsafe registration");
        assert!(!matches(&fixture, 42, &program, uid));
        std::fs::remove_file(&registration).expect("remove registration");
        std::os::unix::fs::symlink(&program, &registration).expect("symlink registration");
        assert!(!matches(&fixture, 42, &program, uid));
    }

    #[cfg(unix)]
    fn native_cli_fixture(directory: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let program = directory.join("tailscale-fixture");
        std::fs::write(directory.join("serve.json"), b"{}").expect("empty Serve config");
        std::fs::write(
            directory.join("expected.json"),
            br#"{"TCP":{"32443":{"TCPForward":"127.0.0.1:32444"}}}"#,
        )
        .expect("expected private forward");
        std::fs::write(&program, r#"#!/bin/sh
set -eu
root=$(dirname "$0")
# The macOS Tailscale app answers as its menu-bar app, on stdout and with a
# zero exit, unless the CLI switch is set; Cinema runs it from launchd.
if [ "${TAILSCALE_BE_CLI:-}" != 1 ]; then
  printf '%s\n' 'The Tailscale GUI failed to start: The operation could not be completed. (Tailscale.CLIError error 3.)'
  exit 0
fi
printf '%s\n' "$*" >> "$root/calls"
case "$*" in
  'status --json --peers=false') printf '%s' '{"BackendState":"Running","Self":{"DNSName":"cinema.tail123.ts.net.","TailscaleIPs":["100.80.1.2"],"UserID":42},"User":{"42":{"LoginName":"owner@example.com"}},"CurrentTailnet":{"Name":"owner@example.com","MagicDNSSuffix":"tail123.ts.net"}}' ;;
  'serve status --json') cat "$root/serve.json" ;;
  'serve --bg --tcp=32443 tcp://127.0.0.1:32444') cp "$root/expected.json" "$root/serve.json" ;;
  'serve --tcp=32443 off') printf '{}' > "$root/serve.json" ;;
  *) exit 97 ;;
esac
"#).expect("fixture CLI");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700))
            .expect("fixture executable");
        program
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn managed_native_setup_creates_only_fixed_private_forward() {
        use plurx_core::store::{keys, SettingsStore, SqliteStore};
        let directory = tempfile::tempdir().expect("fixture");
        let program = native_cli_fixture(directory.path());
        let store = SqliteStore::open_in_memory().expect("store");
        store
            .put_setting(keys::SHARING_ENABLED, "1")
            .await
            .expect("enable");
        let mut discovered = None;
        let address = native_setup_with_program(
            directory.path(),
            true,
            Some(&store),
            &mut discovered,
            true,
            &Cli::host(&program),
        )
        .await
        .expect("automatic private forwarding")
        .expect("host address");
        assert_eq!(address.ipv4, Ipv4Addr::new(100, 80, 1, 2));
        assert_eq!(discovered.as_ref().map(|a| a.ipv4), Some(address.ipv4));
        let identity = address.identity();
        assert_eq!(identity.login_name.as_deref(), Some("owner@example.com"));
        assert_eq!(identity.tailnet.as_deref(), Some("tail123.ts.net"));
        assert_eq!(identity.dns_name, "cinema.tail123.ts.net");
        assert!(directory.path().join("serve-owned.json").is_file());
        let calls = std::fs::read_to_string(directory.path().join("calls")).expect("calls");
        assert_eq!(
            calls.lines().collect::<Vec<_>>(),
            vec![
                "status --json --peers=false",
                "serve status --json",
                "serve --bg --tcp=32443 tcp://127.0.0.1:32444",
                "serve status --json",
            ]
        );
        store
            .put_setting(keys::SHARING_ENABLED, "0")
            .await
            .expect("disable");
        native_setup_with_program(
            directory.path(),
            false,
            Some(&store),
            &mut discovered,
            true,
            &Cli::host(&program),
        )
        .await
        .expect("owned forwarding cleanup");
        assert!(!directory.path().join("serve-owned.json").exists());
        assert_eq!(
            read_json(&directory.path().join("serve.json")),
            Ok(json!({}))
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unmanaged_native_observation_discovers_egress_without_host_mutation() {
        use plurx_core::store::SqliteStore;
        let directory = tempfile::tempdir().expect("fixture");
        let program = native_cli_fixture(directory.path());
        let store = SqliteStore::open_in_memory().expect("store");
        for (config, expected) in [
            (json!({}), Err(SetupState::NativeSetupRequired)),
            (json!({"TCP":{"32443":{"TCPForward":TARGET}}}), Ok(true)),
            (
                json!({"TCP":{"32443":{"TCPForward":"127.0.0.1:9000"}}}),
                Err(SetupState::PortConflict),
            ),
        ] {
            write_json(&directory.path().join("serve.json"), &config).expect("config");
            let mut discovered = None;
            let result = native_setup_with_program(
                directory.path(),
                true,
                Some(&store),
                &mut discovered,
                false,
                &Cli::host(&program),
            )
            .await;
            assert_eq!(
                result.map(|address| address.is_some()).map_err(|f| f.state),
                expected
            );
            assert_eq!(
                discovered.as_ref().map(|a| a.ipv4),
                Some(Ipv4Addr::new(100, 80, 1, 2))
            );
            assert_eq!(read_json(&directory.path().join("serve.json")), Ok(config));
            assert!(!directory.path().join("serve-owned.json").exists());
        }
        let calls = std::fs::read_to_string(directory.path().join("calls")).expect("calls");
        assert_eq!(calls.lines().count(), 6);
        assert!(calls
            .lines()
            .all(|line| matches!(line, "status --json --peers=false" | "serve status --json")));
        native_setup_with_program(
            directory.path(),
            false,
            Some(&store),
            &mut None,
            false,
            &Cli::host(&program),
        )
        .await
        .expect("disabled observation");
        assert_eq!(
            std::fs::read_to_string(directory.path().join("calls")).expect("calls"),
            calls
        );
    }

    #[cfg(unix)]
    fn assert_reaped(pid_file: &std::path::Path) {
        let pid: i32 = std::fs::read_to_string(pid_file)
            .expect("child pid")
            .trim()
            .parse()
            .expect("pid");
        assert!(pid > 1);
        // SAFETY: signal zero observes only the exact fixture PID.
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "child still exists after settlement"
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn host_command_timeout_reaps_before_returning() {
        let directory = tempfile::tempdir().expect("fixture");
        let pid_file = directory.path().join("child.pid");
        let result = super::command_with_timeout(
            std::path::Path::new("/bin/sh"),
            &[
                "-c",
                "echo $$ > \"$1\"; exec /bin/sleep 300",
                "host-fixture",
                pid_file.to_str().expect("path"),
            ],
            std::time::Duration::from_secs(2),
        )
        .await;
        assert_eq!(
            result.map_err(|f| f.state),
            Err(super::SetupState::Unavailable)
        );
        assert_reaped(&pid_file);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn host_command_cancellation_reaps_before_returning() {
        let directory = tempfile::tempdir().expect("fixture");
        let pid_file = directory.path().join("child.pid");
        let child_path = pid_file.clone();
        let cancel = tokio_util::sync::CancellationToken::new();
        let child_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            plurx_core::process::bounded::cancellable(
                child_cancel,
                super::command(
                    std::path::Path::new("/bin/sh"),
                    &[
                        "-c",
                        "echo $$ > \"$1\"; exec /bin/sleep 300",
                        "host-fixture",
                        child_path.to_str().expect("path"),
                    ],
                ),
            )
            .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if tokio::fs::read_to_string(&pid_file)
                    .await
                    .ok()
                    .and_then(|text| text.trim().parse::<i32>().ok())
                    .is_some_and(|pid| pid > 1)
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("child announced itself");
        cancel.cancel();
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("settled cancellation")
            .expect("joined fixture");
        assert_eq!(
            result.map_err(|f| f.state),
            Err(super::SetupState::Unavailable)
        );
        assert_reaped(&pid_file);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn host_command_preserves_status_and_output_bound() {
        let shell = std::path::Path::new("/bin/sh");
        let state = |r: super::Setup<Vec<u8>>| r.map_err(|f| f.state);
        assert_eq!(
            state(super::command(shell, &["-c", "printf ready"]).await),
            Ok(b"ready".to_vec())
        );
        // A failed command reports what the tool said; only its own words
        // about permission or sign-in choose those states.
        let failed = super::command(
            shell,
            &[
                "-c",
                "echo 'serve config denied: Access denied' >&2; exit 7",
            ],
        )
        .await
        .expect_err("nonzero exit");
        assert_eq!(failed.state, super::SetupState::PermissionRequired);
        assert!(failed.detail.contains("status 7"), "{}", failed.detail);
        assert!(failed.detail.contains("Access denied"), "{}", failed.detail);
        let failed = super::command(shell, &["-c", "echo 'To authenticate, visit: https://login.example/a/secret' >&2; echo 'Logged out.' >&2; exit 1"])
            .await
            .expect_err("nonzero exit");
        assert!(
            !failed.detail.contains("secret"),
            "links never reach a page or log: {}",
            failed.detail
        );
        assert_eq!(
            state(super::command(shell, &["-c", "exit 7"]).await),
            Err(super::SetupState::Unavailable)
        );
        assert_eq!(
            state(super::command(shell, &["-c", "yes x | head -c 262145"]).await),
            Err(super::SetupState::Unavailable)
        );
        assert_eq!(
            state(super::command(shell, &["-c", "yes x | head -c 262145; exit 7"]).await),
            Err(super::SetupState::Unavailable)
        );
        // An unexplained refusal of a Serve change keeps meaning the host
        // denied Cinema the change; a read-only observation does not.
        assert_eq!(
            super::command_mutation(shell, &["-c", "echo 'serve: request failed' >&2; exit 1"])
                .await
                .map_err(|f| f.state),
            Err(super::SetupState::PermissionRequired)
        );
        // Classification reads all of stderr, not only the line shown.
        assert_eq!(
            state(
                super::command(
                    shell,
                    &[
                        "-c",
                        "printf 'error\\nAccess denied: serve config\\n' >&2; exit 1"
                    ]
                )
                .await
            ),
            Err(super::SetupState::PermissionRequired)
        );
        // The macOS CLI switch reaches every Tailscale invocation.
        assert_eq!(
            state(super::command(shell, &["-c", "printf %s \"$TAILSCALE_BE_CLI\""]).await),
            Ok(b"1".to_vec())
        );
    }

    use super::*;
    use serde_json::json;
    fn endpoint(index: u8) -> Endpoint {
        HostAddress {
            ipv4: Ipv4Addr::new(100, 80, 1, index),
            ipv6: None,
            ts_fqdn: format!("cinema{index}.tail123.ts.net"),
            tailscale_online: None,
            login_name: None,
            tailnet: None,
        }
        .endpoint(format!("{index:064x}"))
        .expect("synthetic sharing host fixture")
    }
    #[test]
    fn automatic_endpoint_publication_preserves_cluster_selection_and_custom_ports() {
        let selected = (1..=4).map(endpoint).collect::<Vec<_>>();
        // Earlier releases read four: a fifth waits until none is left.
        assert!(merge_endpoint(selected.clone(), endpoint(5), None, false)
            .expect("synthetic sharing host fixture")
            .is_none());
        let longer = merge_endpoint(selected.clone(), endpoint(5), None, true)
            .expect("synthetic sharing host fixture")
            .expect("a longer list");
        assert_eq!(longer, (1..=5).map(endpoint).collect::<Vec<_>>());
        let mut corrected = endpoint(2);
        corrected.spki_sha256 = "a".repeat(64);
        let updated = merge_endpoint(selected.clone(), corrected.clone(), None, false)
            .expect("synthetic sharing host fixture")
            .expect("synthetic sharing host fixture");
        assert_eq!(updated.len(), 4);
        assert_eq!(updated[1], corrected);
        assert_eq!(updated[0], selected[0]);
        assert_eq!(updated[2..], selected[2..]);
        let mut custom = endpoint(2);
        custom.port = 8443;
        assert!(merge_endpoint(vec![custom], endpoint(2), None, false)
            .expect("synthetic sharing host fixture")
            .is_none());
        assert!(merge_endpoint(selected, endpoint(2), None, false)
            .expect("synthetic sharing host fixture")
            .is_none());
    }
    #[test]
    fn a_switch_publishes_the_new_address_beside_the_old_one() {
        let old = endpoint(1);
        let other = endpoint(3);
        let mut new = endpoint(2);
        // One server keeps one certificate across the switch.
        new.spki_sha256.clone_from(&old.spki_sha256);
        let published = vec![old.clone(), other.clone()];
        assert_eq!(
            replaced_address(&published, &new),
            Some(old.ts_fqdn.clone())
        );
        assert_eq!(replaced_address(&published, &old), None);
        let both = merge_endpoint(published, new.clone(), Some(&old.ts_fqdn), false)
            .expect("valid")
            .expect("changed");
        assert_eq!(both, [old.clone(), other.clone(), new.clone()]);
        // The next pass changes nothing, and neither address replaces the other.
        assert!(
            merge_endpoint(both.clone(), new.clone(), Some(&old.ts_fqdn), false)
                .expect("valid")
                .is_none()
        );
        // A renamed own device still replaces its own address only.
        let mut renamed = new.clone();
        renamed.ts_fqdn = "cinema9.tail123.ts.net".into();
        assert_eq!(
            merge_endpoint(both.clone(), renamed.clone(), Some(&old.ts_fqdn), false)
                .expect("valid")
                .expect("changed"),
            [old.clone(), other.clone(), renamed]
        );
        // New invitations carry the new address only, but never none at all.
        assert_eq!(
            without_retiring(both, |name| name == old.ts_fqdn),
            [other, new]
        );
        assert_eq!(
            without_retiring(vec![old.clone()], |name| name == old.ts_fqdn),
            [old]
        );
    }
    #[test]
    fn a_switch_keeps_the_host_until_the_own_node_was_ready_once() {
        use crate::sharing_route::{Route, Saved};
        use plurx_core::sharing_tls::PinnedEgress;
        let manager = crate::sharing::SharingManager::new(
            std::sync::Arc::new(plurx_core::secrets::CredentialKey::from_bytes([19; 32])),
            PathBuf::from("unused/sharing-tls"),
            Default::default(),
        );
        let host = |manager: &crate::sharing::SharingManager| match manager.egress() {
            PinnedEgress::Interface(_) => true,
            PinnedEgress::LocalAddress(ip) => !ip.is_unspecified(),
            PinnedEgress::OwnNode(_) => false,
        };
        let address = Some(IpAddr::V4(Ipv4Addr::new(100, 80, 1, 1)));
        manager.set_route(Saved::SWITCHED);
        manager.observe_host_setup(SetupState::Pending.status(), address, None);
        assert!(host(&manager));
        assert_eq!(manager.carrier(), Route::Host);
        assert!(manager.own_node_socket().is_none());
        manager.set_route(Saved::SWITCHED.joined());
        // From here on the host is no fallback.
        assert!(matches!(manager.egress(), PinnedEgress::LocalAddress(ip) if ip.is_unspecified()));
        manager.observe_host_setup(
            SetupState::Ready.status(),
            address,
            Some(plurx_core::sharing_tls::NodeSocket {
                path: PathBuf::from("unused/tailscaled.sock"),
                pid: 1,
            }),
        );
        assert!(matches!(manager.egress(), PinnedEgress::OwnNode(_)));
        manager.route_unresolved();
        assert!(matches!(manager.egress(), PinnedEgress::LocalAddress(ip) if ip.is_unspecified()));
    }
    #[test]
    fn only_the_installed_host_component_is_reported_as_legacy() {
        use plurx_core::config::{SharingEgressConfig, SharingNetworkConfig};
        let directory = tempfile::tempdir().expect("synthetic sharing host fixture");
        // A bridge config written by hand never installed anything on the host.
        let mut network = SharingNetworkConfig {
            listener_profile: SharingListenerProfile::DockerBridge,
            bind: "0.0.0.0:32444"
                .parse()
                .expect("synthetic sharing host fixture"),
            egress: SharingEgressConfig::LocalAddress {
                address: "172.30.44.2".parse().expect("bridge address"),
            },
            require_host_egress_guard: false,
        };
        assert!(!legacy_host_component(&network, directory.path()));
        // The installer's generated node config always set the guard.
        network.require_host_egress_guard = true;
        assert!(legacy_host_component(&network, directory.path()));
        // Only the root worker wrote a report.
        network.require_host_egress_guard = false;
        std::fs::write(directory.path().join("report.json"), "{}")
            .expect("synthetic sharing host fixture");
        assert!(legacy_host_component(&network, directory.path()));
    }
    #[test]
    fn own_node_is_the_only_route_and_only_once_ready() {
        use plurx_core::{
            config::{SharingEgressConfig, SharingNetworkConfig},
            secrets::CredentialKey,
            sharing_tls::PinnedEgress,
        };
        use std::sync::Arc;
        // An earlier release's bridge config is still parsed, and ignored.
        let config = SharingNetworkConfig {
            listener_profile: SharingListenerProfile::DockerBridge,
            bind: "0.0.0.0:32444"
                .parse()
                .expect("synthetic sharing host fixture"),
            egress: SharingEgressConfig::LocalAddress {
                address: "172.30.44.2".parse().expect("bridge address"),
            },
            require_host_egress_guard: true,
        };
        let manager = crate::sharing::SharingManager::new(
            Arc::new(CredentialKey::from_bytes([19; 32])),
            PathBuf::from("unused-own-node-sharing-fixture"),
            config,
        );
        manager.set_route(crate::sharing_route::Saved::OWN);
        assert!(matches!(manager.egress(), PinnedEgress::LocalAddress(ip) if ip.is_unspecified()));
        let node = plurx_core::sharing_tls::NodeSocket {
            path: PathBuf::from("unused/tailscaled.sock"),
            pid: 1,
        };
        manager.observe_host_setup(SetupState::Ready.status(), None, Some(node.clone()));
        assert!(matches!(manager.egress(), PinnedEgress::OwnNode(route) if route == node));
        manager.observe_host_setup(SetupState::Pending.status(), None, None);
        assert!(matches!(manager.egress(), PinnedEgress::LocalAddress(ip) if ip.is_unspecified()));
    }
    #[test]
    fn own_node_cli_names_its_socket_before_every_command() {
        let cli = Cli::own(
            Path::new("/usr/local/bin/tailscale"),
            PathBuf::from("/data/sharing-node/tailscaled.sock"),
        );
        assert_eq!(
            cli.args(&["serve", "status", "--json"]),
            [
                "--socket=/data/sharing-node/tailscaled.sock",
                "serve",
                "status",
                "--json"
            ]
        );
        assert_eq!(
            Cli::host(Path::new("/usr/bin/tailscale")).args(&["status"]),
            ["status"]
        );
    }
    #[test]
    fn own_node_sign_in_links_and_lock_state_are_read_narrowly() {
        assert_eq!(
            sign_in_link(&json!({"AuthURL":"https://login.tailscale.com/a/abc123"})).as_deref(),
            Some("https://login.tailscale.com/a/abc123")
        );
        for url in [
            "https://evil.example/a/x",
            "https://login.tailscale.com/a/x y",
            "",
        ] {
            assert!(sign_in_link(&json!({"AuthURL":url})).is_none());
        }
        assert!(locked_out(&json!({"Health":["this node is locked out; it will not have connectivity until it is signed"]})).is_some());
        assert!(locked_out(&json!({"Health":["some other warning"]})).is_none());
        assert!(locked_out(&json!({})).is_none());
    }
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn native_default_binding_uses_discovered_tailnet_ip_and_preserves_explicit_binding() {
        use plurx_core::{
            config::{SharingEgressConfig, SharingNetworkConfig},
            secrets::CredentialKey,
            sharing_tls::PinnedEgress,
        };
        use std::sync::Arc;
        let discovered = IpAddr::V4(Ipv4Addr::new(100, 80, 1, 2));
        let manager = crate::sharing::SharingManager::new(
            Arc::new(CredentialKey::from_bytes([17; 32])),
            PathBuf::from("unused-native-sharing-fixture"),
            SharingNetworkConfig::default(),
        );
        manager.observe_host_setup(
            SetupState::PermissionRequired.status(),
            Some(discovered),
            None,
        );
        assert!(matches!(manager.egress(), PinnedEgress::LocalAddress(ip) if ip == discovered));
        let explicit = IpAddr::V4(Ipv4Addr::new(100, 80, 1, 3));
        let config = SharingNetworkConfig {
            egress: SharingEgressConfig::LocalAddress { address: explicit },
            ..Default::default()
        };
        let manager = crate::sharing::SharingManager::new(
            Arc::new(CredentialKey::from_bytes([18; 32])),
            PathBuf::from("unused-native-sharing-fixture"),
            config,
        );
        manager.observe_host_setup(SetupState::Ready.status(), Some(discovered), None);
        assert!(matches!(manager.egress(), PinnedEgress::LocalAddress(ip) if ip == explicit));
    }
    #[test]
    fn host_identity_accepts_only_private_tailnet_addresses() {
        let fixture = |ip: &str| json!({"BackendState":"Running","Self":{"DNSName":"cinema.tail123.ts.net.","TailscaleIPs":[ip]}});
        assert_eq!(
            host_address(&fixture("100.80.1.2"))
                .expect("synthetic sharing host fixture")
                .ts_fqdn,
            "cinema.tail123.ts.net"
        );
        assert!(host_address(&fixture("192.168.1.2")).is_err());
        assert!(host_address(&json!({"BackendState":"NeedsLogin"})).is_err());
    }
    #[test]
    fn host_online_observation_distinguishes_disconnected_and_legacy_reports() {
        let mut status = json!({"BackendState":"Running","Self":{"DNSName":"cinema.tail123.ts.net.","TailscaleIPs":["100.80.1.2"]}});
        for (value, expected) in [
            (json!(true), Some(true)),
            (json!(false), Some(false)),
            (json!("true"), None),
            (json!(null), None),
        ] {
            status["Self"]["Online"] = value;
            let address = host_address(&status).expect("valid private identity");
            assert_eq!(address.tailscale_online, expected);
            let mut observation = SetupState::Ready.status();
            observation.tailscale_online = address.tailscale_online;
            let wire = serde_json::to_value(observation).expect("observed status");
            assert_eq!(
                wire["state"], "ready",
                "online is independent from configured forwarding"
            );
            assert_eq!(
                wire.get("tailscale_online")
                    .and_then(serde_json::Value::as_bool),
                expected
            );
        }
        let legacy: HostAddress = serde_json::from_value(
            json!({"ipv4":"100.80.1.2","ipv6":null,"ts_fqdn":"cinema.tail123.ts.net"}),
        )
        .expect("older host helper report");
        assert_eq!(legacy.tailscale_online, None);
        assert!(serde_json::to_value(legacy)
            .expect("legacy address")
            .get("tailscale_online")
            .is_none());
    }

    #[test]
    fn visible_peers_exclude_sharee_nodes_and_unknown_hosts() {
        let status = json!({"BackendState":"Running","Peer":{
            "a":{"DNSName":"source.tail111.ts.net.","TailscaleIPs":["100.64.1.1","fd7a:115c:a1e0::1"],"Online":true},
            "b":{"DNSName":"","TailscaleIPs":["100.64.2.2"],"Online":true,"ShareeNode":true}
        }});
        let peers = parse_visible_peers(&status).expect("running host");
        let source: IpAddr = "100.64.1.1".parse().expect("fixture");
        assert_eq!(peers[&source].dns_name, "source.tail111.ts.net");
        assert_eq!(peers[&source].online, Some(true));
        assert!(peers.contains_key(&"fd7a:115c:a1e0::1".parse::<IpAddr>().expect("fixture")));
        assert!(
            !peers[&"100.64.2.2".parse::<IpAddr>().expect("fixture")].dialable,
            "a sharee node may connect in but cannot be dialled"
        );
        assert!(peers[&source].dialable);
        assert!(
            parse_visible_peers(&json!({"BackendState":"Running","Peer":null}))
                .expect("no peers")
                .is_empty()
        );
        assert!(parse_visible_peers(&json!({"BackendState":"NeedsLogin"})).is_none());
    }
    #[test]
    fn sharing_setup_never_replaces_other_services_or_public_rules() {
        assert_eq!(
            serve_rule(&json!({"TCP":{"443":{"HTTPS":true}}})),
            ServeRule::Missing
        );
        assert_eq!(
            serve_rule(&json!({"Foreground":{"unrelated":{"TCP":{"443":{"HTTPS":true}}}}})),
            ServeRule::Missing
        );
        assert_eq!(
            serve_rule(&json!({"TCP":{"32443":{"TCPForward":TARGET}}})),
            ServeRule::Ours
        );
        assert_eq!(
            serve_rule(&json!({"TCP":{"32443":{"TCPForward":"127.0.0.1:9999"}}})),
            ServeRule::Conflict
        );
        assert_eq!(
            serve_rule(
                &json!({"TCP":{"32443":{"TCPForward":TARGET}},"AllowFunnel":{"cinema.tail123.ts.net:32443":true}})
            ),
            ServeRule::Conflict
        );
    }
}
