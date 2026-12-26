//! Configuration: sane defaults, one optional TOML file, env overrides.
//! (REQ-OPS-2: defaults + file + env; settings edited at runtime live in the
//! Store, not here — this file covers only what's needed before the Store opens.)

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::ConfigError;
pub mod https;
pub use https::HttpsConfig;

/// Default HTTP port. Deliberately near — but never colliding with — the
/// 32400-era ports ex-Plex users already have muscle memory for.
pub const DEFAULT_PORT: u16 = 32400;
/// The server name a deployment has when the operator never chose one. It is
/// branding, shared by every fresh install and every node of a cluster, so it
/// names no machine.
pub const DEFAULT_SERVER_NAME: &str = "plurx";

/// Whether `configured` is the shipped default rather than a name an operator
/// chose (blank counts as the default).
#[must_use]
pub fn is_default_server_name(configured: &str) -> bool {
    let configured = configured.trim();
    configured.is_empty() || configured.eq_ignore_ascii_case(DEFAULT_SERVER_NAME)
}

/// The name a person should read for a server: the operator's chosen name when
/// there is one, otherwise the machine's hostname, and the default only when
/// neither exists. The LAN picker label and every client's server label use
/// this one rule.
#[must_use]
pub fn server_display_name(configured: &str, hostname: Option<&str>) -> String {
    if !is_default_server_name(configured) {
        return configured.trim().to_owned();
    }
    hostname
        .map(str::trim)
        .filter(|host| !host.is_empty())
        .map_or_else(|| DEFAULT_SERVER_NAME.to_owned(), ToOwned::to_owned)
}
/// Jellyfin's own default HTTP port. Jellyfin clients assume it, at the
/// server root, when the user types only a host, so the compatibility
/// facade answers there too (see [`ServerConfig::jellyfin_port`]).
pub const DEFAULT_JELLYFIN_PORT: u16 = 8096;
/// Default Raft replication port, adjacent to the public HTTP API.
pub const DEFAULT_RAFT_PORT: u16 = 32401;
/// Default authenticated node-to-node API port.
pub const DEFAULT_CLUSTER_API_PORT: u16 = 32402;
/// Maximum share of a library that one complete scan may remove.
pub const DEFAULT_SCAN_PRUNE_PERCENT: u8 = 10;
/// Default bounded-replica apply backlog. The optimization remains disabled
/// until an operator explicitly enables it cluster-wide.
pub const DEFAULT_BOUNDED_REPLICA_MAX_LAG_ENTRIES: u64 = 64;
pub const MAX_BOUNDED_REPLICA_MAX_LAG_ENTRIES: u64 = 10_000;
/// Preserve incumbent cadence until measured disk/replay evidence chooses N.
pub const DEFAULT_LOGS_UNTIL_SNAPSHOT: u64 = 10_000;
pub const MIN_LOGS_UNTIL_SNAPSHOT: u64 = 1_000;
pub const MAX_LOGS_UNTIL_SNAPSHOT: u64 = 200_000;
/// Deadline for one non-final Raft snapshot chunk RPC.
pub const DEFAULT_SNAPSHOT_CHUNK_TIMEOUT_SECS: u64 = 30;
pub const MIN_SNAPSHOT_CHUNK_TIMEOUT_SECS: u64 = 5;
pub const MAX_SNAPSHOT_CHUNK_TIMEOUT_SECS: u64 = 300;
/// Absolute deadline for the transfer stage of one Raft snapshot attempt.
pub const DEFAULT_SNAPSHOT_TRANSFER_TIMEOUT_SECS: u64 = 1_200;
pub const MIN_SNAPSHOT_TRANSFER_TIMEOUT_SECS: u64 = 60;
pub const MAX_SNAPSHOT_TRANSFER_TIMEOUT_SECS: u64 = 14_400;
/// Deadline for the final snapshot installation RPC.
pub const DEFAULT_INSTALL_SNAPSHOT_TIMEOUT_SECS: u64 = 120;
pub const MIN_INSTALL_SNAPSHOT_TIMEOUT_SECS: u64 = 10;
pub const MAX_INSTALL_SNAPSHOT_TIMEOUT_SECS: u64 = 3_600;

const DEFAULT_CONFIG_PATHS: &[&str] = &["plurx.toml", "/etc/plurx/plurx.toml"];

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub server: ServerConfig,
    /// Boot-only source metadata for node-local HTTPS administration.
    #[serde(skip)]
    pub https_local: Option<https::HttpsLocalConfig>,
    pub storage: StorageConfig,
    pub sharing: SharingNetworkConfig,
    pub support: SupportConfig,
    /// Forward-compatible cluster settings. M0 reads these without changing
    /// the production SQLite backend; later clustering releases activate them.
    pub cluster: ClusterConfig,
}

/// Non-secret node-local references for the independent support destination.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SupportConfig {
    pub origin: String,
    pub publisher_id: String,
    pub publisher_secret_file: PathBuf,
    pub development_local: bool,
}
impl SupportConfig {
    pub fn configured(&self) -> bool {
        !self.origin.is_empty()
            && !self.publisher_id.is_empty()
            && !self.publisher_secret_file.as_os_str().is_empty()
    }
    fn validate(&self) -> Result<(), ConfigError> {
        if self.origin.is_empty()
            && self.publisher_id.is_empty()
            && self.publisher_secret_file.as_os_str().is_empty()
        {
            return Ok(());
        }
        let fail = || {
            ConfigError::Value{key:"support".into(),message:"requires a fixed HTTPS origin, publisher ID and protected credential-file reference; loopback HTTP requires development_local".into()}
        };
        if !self.configured()
            || self.publisher_id.len() > 64
            || !self
                .publisher_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        {
            return Err(fail());
        }
        let url = reqwest::Url::parse(&self.origin).map_err(|_| fail())?;
        if url.username() != ""
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path() != "/"
            || url.host_str().is_none()
            || (url.scheme() != "https"
                && !(self.development_local
                    && url.scheme() == "http"
                    && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))))
        {
            return Err(fail());
        }
        Ok(())
    }
}

/// Node-local transport configuration; enabled is stored in replicated Settings.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SharingNetworkConfig {
    pub listener_profile: SharingListenerProfile,
    pub bind: SocketAddr,
    pub egress: SharingEgressConfig,
    /// Written by an earlier release's host sharing installer. Ignored: a
    /// container now dials only through its own Tailscale node. Still parsed
    /// so those node configs start; Settings reports the leftover component.
    pub require_host_egress_guard: bool,
}
impl Default for SharingNetworkConfig {
    fn default() -> Self {
        Self {
            listener_profile: SharingListenerProfile::HostLoopback,
            bind: SocketAddr::from(([127, 0, 0, 1], 32444)),
            require_host_egress_guard: false,
            egress: SharingEgressConfig::Interface {
                name: "tailscale0".into(),
            },
        }
    }
}
/// Operator-selected namespace profile, independent of saved Sharing enablement.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SharingListenerProfile {
    #[default]
    HostLoopback,
    DockerBridge,
}
impl SharingNetworkConfig {
    /// A bridge declaration requires a concrete RFC1918 source address. The
    /// daemon cannot inspect the host's published ports or forwarding policy;
    /// deployment preflight and runtime qualification own those proofs.
    pub fn listener_bind_is_allowed(&self) -> bool {
        if self.bind.port() == 0 {
            return false;
        }
        match self.listener_profile {
            SharingListenerProfile::HostLoopback => self.bind.ip().is_loopback(),
            SharingListenerProfile::DockerBridge => {
                let SharingEgressConfig::LocalAddress {
                    address: std::net::IpAddr::V4(address),
                } = self.egress
                else {
                    return false;
                };
                cfg!(target_os = "linux")
                    && address.is_private()
                    && (self.bind.ip() == std::net::IpAddr::V4(address)
                        || self.bind.ip() == std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED))
            }
        }
    }
}
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum SharingEgressConfig {
    Interface { name: String },
    LocalAddress { address: std::net::IpAddr },
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    /// Human-visible server name (cluster-wide identity comes later; REQ-HA-5).
    pub name: String,
    /// Address the HTTP API binds to.
    pub bind: SocketAddr,
    /// Reverse-proxy networks whose appended forwarding hops may be trusted
    /// for security-sensitive client-address decisions.
    pub trusted_proxies: Vec<ipnet::IpNet>,
    /// Port, on `bind`'s address, where the Jellyfin compatibility facade
    /// also answers at the server root, so a Jellyfin client given only a
    /// host name reaches it. `0` turns this listener off. Whether the facade
    /// answers at all is still the Settings -> Developer switch.
    pub jellyfin_port: u16,
    pub https: HttpsConfig,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            name: DEFAULT_SERVER_NAME.to_owned(),
            bind: SocketAddr::from(([0, 0, 0, 0], DEFAULT_PORT)),
            trusted_proxies: Vec::new(),
            jellyfin_port: DEFAULT_JELLYFIN_PORT,
            https: HttpsConfig::default(),
        }
    }
}

impl ServerConfig {
    /// Where the Jellyfin standard-port listener binds: `bind`'s address on
    /// `jellyfin_port`. `None` when it is off, or when it names the main
    /// listener's own port, which already serves the facade at `/jellyfin`.
    pub fn jellyfin_bind(&self) -> Option<SocketAddr> {
        (self.jellyfin_port != 0 && self.jellyfin_port != self.bind.port())
            .then(|| SocketAddr::new(self.bind.ip(), self.jellyfin_port))
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct StorageConfig {
    /// Authoritative database, identity, secrets, and compatibility root.
    pub data_dir: PathBuf,
    /// Optional root for persistent node-local artwork, transcode, subtitle,
    /// and offline bytes. Empty preserves the legacy layout under `data_dir`.
    pub cache_dir: PathBuf,
    /// Optional disposable live-transcode scratch directory. Empty preserves
    /// the legacy `<data_dir>/transcode` path.
    pub transcode_dir: PathBuf,
    /// Refuse vanished-file reconciliation above this percentage of the
    /// library's known files. `0` disables automatic deletion.
    pub scan_prune_percent: u8,
}

impl Default for StorageConfig {
    fn default() -> Self {
        StorageConfig {
            data_dir: PathBuf::from("./data"),
            cache_dir: PathBuf::new(),
            transcode_dir: PathBuf::new(),
            scan_prune_percent: DEFAULT_SCAN_PRUNE_PERCENT,
        }
    }
}

/// Configuration reserved for the embedded cluster backend.
///
/// Unlike the surrounding config sections this intentionally tolerates
/// unknown keys. An M0 binary must be able to read a config written by a later
/// clustering release during rollback, while typos in the existing server and
/// storage sections must continue to fail closed.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default)]
pub struct ClusterConfig {
    /// Raft replication listener. It is not part of the public HTTP API.
    pub raft_bind: SocketAddr,
    /// Authenticated node-to-node request listener.
    pub api_bind: SocketAddr,
    /// Reachable address advertised to peers; empty means derive it locally.
    pub advertise_host: String,
    /// Public plurxd base URL a joining node uses to redeem its one-time
    /// credential. Empty derives `http://<advertise_host>:<server port>`.
    pub join_url: String,
    /// Node-specific public plurxd base URL peers use for artwork recovery.
    /// Empty derives `http://<advertise_host>:<server port>` and deliberately
    /// does not inherit `join_url`, which may name a shared load balancer.
    pub artwork_url: String,
    /// Origin this node's household clients use, published to them through
    /// `GET /api/v1/cluster/ingress`. Empty derives it from `advertise_host`:
    /// `https://` on the visible HTTPS port when HTTPS is enabled, otherwise
    /// `http://` on the server port. With `advertise_host` empty too, the node
    /// publishes none.
    pub client_url: String,
    /// Single-use join-token file; empty means bootstrap/reopen one voter.
    pub join_token_file: PathBuf,
    /// Required network boundary when inter-node transport is not using TLS.
    pub trusted_network: String,
    /// Node-local key that wraps durable credentials plurx must replay rather
    /// than verify — today only the Trakt bearer pair. Empty means
    /// `<data_dir>/credentials.key`.
    ///
    /// This lives in `[cluster]` rather than `[storage]` for the reason §3.2
    /// gives: the cluster section tolerates unknown keys, so an operator who
    /// sets it and then rolls back to an older binary still gets a config that
    /// loads. It applies to the single-node SQLite backend too — the key is
    /// what makes a replicated row safe to write, so it has to exist before
    /// replication is switched on, not with it.
    pub credential_key_file: PathBuf,
    /// Optional node-local mount point for a cache filesystem shared by
    /// multiple voters. A path is only a candidate; the daemon admits it
    /// after an authenticated two-way canary succeeds.
    pub shared_cache_dir: PathBuf,
    /// Operator-stable identity for the shared filesystem. Combined with the
    /// replicated cluster id so unrelated clusters cannot alias one mount.
    pub shared_cache_id: String,
    /// Initial preference for bounded local catalogue reads. The replicated
    /// Developer setting overrides this seed without restarting nodes.
    pub bounded_replica_reads: bool,
    /// Maximum quorum-commit to local-applied entry gap admitted for one
    /// bounded catalogue query.
    pub bounded_replica_max_lag_entries: u64,
    /// Local Hiqlite read-only connection pool. Four is the measured/default
    /// baseline; the bounded knob permits retained 4/8/16 comparison runs.
    pub read_pool_size: usize,
    /// Node-local Raft snapshot cadence; must match across voters at restart.
    pub logs_until_snapshot: u64,
    /// Deadline for one non-final snapshot chunk RPC, including admission,
    /// frame delivery, and acknowledgement.
    pub snapshot_chunk_timeout_secs: u64,
    /// Absolute deadline for the transfer stage of one snapshot attempt.
    pub snapshot_transfer_timeout_secs: u64,
    /// Deadline for the final snapshot installation RPC.
    pub install_snapshot_timeout_secs: u64,
    /// Raft and API listeners the process already owns for `raft_bind` and
    /// `api_bind`. Never read from a file: a caller that binds the cluster
    /// ports itself puts them here, and every voter start for this config
    /// serves on those sockets rather than binding the addresses again.
    #[serde(skip)]
    pub listeners: ClusterListeners,
}

/// Cluster listeners a caller owns for as long as its [`Config`] lives, lent
/// to each voter start that serves on them.
///
/// Reading a port from a bound listener and then dropping it leaves a window
/// in which any other socket on the host — a parallel test, an outgoing
/// connection's ephemeral port — can take that port before the cluster binds
/// it again. The same window opens whenever one voter generation shuts down
/// and the next binds the port, as fresh activation does between its staging
/// voter and the active one. Keeping the bound sockets here closes both: each
/// start serves on a duplicate of the same socket, so the port is never
/// unbound until the last clone of the config is dropped.
///
/// This is for fixtures, not production, and has three limits:
/// - Connections queue on the socket instead of being refused whenever no
///   voter is serving it: before the first start, during Raft startup, and
///   after shutdown. A fixture that needs a stopped node to refuse
///   connections binds its ports per start instead.
/// - Generations must not overlap. Hiqlite signals its plain servers on
///   shutdown without joining them and never stops a TLS voter's servers
///   before the runtime ends, so restarting a TLS voter from the same config
///   in one runtime would leave two accept loops on one socket. Fresh
///   activation is safe: its staging voter is plain and signalled before the
///   active voter starts.
/// - A start on an address the sockets are not bound to binds its own, as
///   [`ClusterListeners::lend`] says.
#[derive(Clone, Default)]
pub struct ClusterListeners(Option<std::sync::Arc<OwnedClusterListeners>>);

/// The Raft and API listeners one [`ClusterListeners`] owns or lends.
#[derive(Debug)]
pub struct OwnedClusterListeners {
    pub raft: std::net::TcpListener,
    pub api: std::net::TcpListener,
}

impl ClusterListeners {
    /// Keep listeners the caller has already bound.
    pub fn owned(raft: std::net::TcpListener, api: std::net::TcpListener) -> Self {
        Self(Some(std::sync::Arc::new(OwnedClusterListeners {
            raft,
            api,
        })))
    }

    /// Whether the caller owns sockets to lend.
    pub fn is_owned(&self) -> bool {
        self.0.is_some()
    }

    /// Duplicates of the owned sockets for one voter start that will listen
    /// on exactly `raft` and `api`, or `None` when the caller owns none or
    /// owns sockets for other addresses, and the start binds its own.
    pub fn lend(
        &self,
        raft: SocketAddr,
        api: SocketAddr,
    ) -> std::io::Result<Option<OwnedClusterListeners>> {
        let Some(owned) = &self.0 else {
            return Ok(None);
        };
        if owned.raft.local_addr()? != raft || owned.api.local_addr()? != api {
            return Ok(None);
        }
        Ok(Some(OwnedClusterListeners {
            raft: owned.raft.try_clone()?,
            api: owned.api.try_clone()?,
        }))
    }
}

impl std::fmt::Debug for ClusterListeners {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            None => formatter.write_str("none"),
            Some(owned) => formatter
                .debug_struct("owned")
                .field("raft", &owned.raft.local_addr().ok())
                .field("api", &owned.api.local_addr().ok())
                .finish(),
        }
    }
}

/// Two configs are equal when they own the same sockets, or none.
impl PartialEq for ClusterListeners {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(left), Some(right)) => std::sync::Arc::ptr_eq(left, right),
            _ => false,
        }
    }
}

impl Default for ClusterConfig {
    fn default() -> Self {
        Self {
            raft_bind: SocketAddr::from(([0, 0, 0, 0], DEFAULT_RAFT_PORT)),
            api_bind: SocketAddr::from(([0, 0, 0, 0], DEFAULT_CLUSTER_API_PORT)),
            advertise_host: String::new(),
            join_url: String::new(),
            artwork_url: String::new(),
            client_url: String::new(),
            join_token_file: PathBuf::new(),
            trusted_network: String::new(),
            credential_key_file: PathBuf::new(),
            shared_cache_dir: PathBuf::new(),
            shared_cache_id: String::new(),
            bounded_replica_reads: true,
            bounded_replica_max_lag_entries: DEFAULT_BOUNDED_REPLICA_MAX_LAG_ENTRIES,
            read_pool_size: 4,
            logs_until_snapshot: DEFAULT_LOGS_UNTIL_SNAPSHOT,
            snapshot_chunk_timeout_secs: DEFAULT_SNAPSHOT_CHUNK_TIMEOUT_SECS,
            snapshot_transfer_timeout_secs: DEFAULT_SNAPSHOT_TRANSFER_TIMEOUT_SECS,
            install_snapshot_timeout_secs: DEFAULT_INSTALL_SNAPSHOT_TIMEOUT_SECS,
            listeners: ClusterListeners::default(),
        }
    }
}

impl ClusterConfig {
    /// Explicit cluster settings after defaults and environment overrides.
    /// Credential storage is shared with the native backend.
    pub fn requests_cluster(&self) -> bool {
        let mut transport = self.clone();
        transport.credential_key_file.clear();
        transport != Self::default()
    }

    /// Where this node's credential-wrapping key lives.
    pub fn credential_key_path(&self, data_dir: &Path) -> PathBuf {
        if self.credential_key_file.as_os_str().is_empty() {
            data_dir.join(crate::secrets::CREDENTIAL_KEY_FILENAME)
        } else {
            self.credential_key_file.clone()
        }
    }
}

impl Config {
    /// Credential ownership is shared by both storage backends. The legacy
    /// configuration key stays supported so upgrades retain the same master.
    pub fn credential_key_path(&self) -> PathBuf {
        self.cluster.credential_key_path(&self.storage.data_dir)
    }

    /// The origin household clients use for this node: `cluster.client_url`,
    /// else `advertise_host` on the visible HTTPS port, or on the HTTP port
    /// while HTTPS is off. `published_https_port` is the value of
    /// [`https::HTTPS_REDIRECT_PORT_ENV`]. `None` without either setting (a
    /// derived loopback or bind address would name nothing a client can
    /// reach), or when `advertise_host` forms no origin.
    pub fn published_client_origin(
        &self,
        published_https_port: Result<String, std::env::VarError>,
    ) -> Result<Option<String>, ConfigError> {
        use crate::cluster::membership_types::normalize_internal_http_base;
        let configured = self.cluster.client_url.trim();
        if !configured.is_empty() {
            return normalize_internal_http_base(configured)
                .map(Some)
                .ok_or_else(|| ConfigError::Value {
                    key: "cluster.client_url".to_owned(),
                    message: "must be an http(s) origin without credentials or a path".to_owned(),
                });
        }
        let host = self.cluster.advertise_host.trim();
        if host.is_empty() {
            return Ok(None);
        }
        let https = &self.server.https;
        let (scheme, port) =
            match https::visible_port(https.enabled.then_some(https.port), published_https_port)? {
                Some(port) => ("https", port),
                None => ("http", self.server.bind.port()),
            };
        let origin = if host.contains(':') && !host.starts_with('[') {
            format!("{scheme}://[{host}]:{port}")
        } else {
            format!("{scheme}://{host}:{port}")
        };
        Ok(normalize_internal_http_base(&origin))
    }

    /// Load configuration.
    ///
    /// Precedence (lowest → highest): built-in defaults, TOML file, `PLURX_*`
    /// env vars. An explicitly given path must exist; the default locations
    /// (`./plurx.toml`, `/etc/plurx/plurx.toml`) are used only if present.
    pub fn load(explicit_path: Option<&Path>) -> Result<Config, ConfigError> {
        let config = Self::load_base(explicit_path)?;
        config.validate_cluster_runtime()?;
        Ok(config)
    }

    /// Load common settings before the daemon has selected its storage runtime.
    pub fn load_base(explicit_path: Option<&Path>) -> Result<Config, ConfigError> {
        let mut config = match explicit_path {
            Some(path) => Self::from_file(path)?,
            None => match DEFAULT_CONFIG_PATHS
                .iter()
                .map(Path::new)
                .find(|p| p.is_file())
            {
                Some(path) => Self::from_file(path)?,
                None => Config::default(),
            },
        };
        config.apply_env()?;
        let mut env_error = None;
        let overrides = https::HttpsOverrides::capture(|name| match std::env::var(name) {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(_) => {
                env_error = Some(name.to_owned());
                None
            }
        });
        if let Some(var) = env_error {
            return Err(ConfigError::Env {
                var,
                message: "must be UTF-8".into(),
            });
        }
        config.resolve_https(overrides)?;
        config.support.validate()?;
        if config.storage.scan_prune_percent > 100 {
            return Err(ConfigError::Value {
                key: "storage.scan_prune_percent".to_owned(),
                message: "must be between 0 and 100".to_owned(),
            });
        }
        Ok(config)
    }

    /// Validate the settings used by clustered storage and peer services.
    pub fn validate_cluster_runtime(&self) -> Result<(), ConfigError> {
        let shared_dir_set = !self.cluster.shared_cache_dir.as_os_str().is_empty();
        let shared_id_set = !self.cluster.shared_cache_id.is_empty();
        if shared_dir_set != shared_id_set {
            return Err(ConfigError::Value {
                key: "cluster.shared_cache_dir".to_owned(),
                message: "shared_cache_dir and shared_cache_id must be configured together"
                    .to_owned(),
            });
        }
        if shared_id_set
            && (self.cluster.shared_cache_id.len() > 64
                || !self
                    .cluster
                    .shared_cache_id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')))
        {
            return Err(ConfigError::Value {
                key: "cluster.shared_cache_id".to_owned(),
                message: "must be 1-64 ASCII letters, digits, dots, dashes, or underscores"
                    .to_owned(),
            });
        }
        if self.cluster.bounded_replica_max_lag_entries > MAX_BOUNDED_REPLICA_MAX_LAG_ENTRIES {
            return Err(ConfigError::Value {
                key: "cluster.bounded_replica_max_lag_entries".to_owned(),
                message: format!(
                    "must be between 0 and {MAX_BOUNDED_REPLICA_MAX_LAG_ENTRIES} entries"
                ),
            });
        }
        if !(1..=16).contains(&self.cluster.read_pool_size) {
            return Err(ConfigError::Value {
                key: "cluster.read_pool_size".to_owned(),
                message: "must be between 1 and 16".to_owned(),
            });
        }
        if !(MIN_LOGS_UNTIL_SNAPSHOT..=MAX_LOGS_UNTIL_SNAPSHOT)
            .contains(&self.cluster.logs_until_snapshot)
        {
            return Err(ConfigError::Value {
                key: "cluster.logs_until_snapshot".to_owned(),
                message: format!("must be between {MIN_LOGS_UNTIL_SNAPSHOT} and {MAX_LOGS_UNTIL_SNAPSHOT} entries"),
            });
        }
        if !(MIN_INSTALL_SNAPSHOT_TIMEOUT_SECS..=MAX_INSTALL_SNAPSHOT_TIMEOUT_SECS)
            .contains(&self.cluster.install_snapshot_timeout_secs)
        {
            return Err(ConfigError::Value {
                key: "cluster.install_snapshot_timeout_secs".to_owned(),
                message: format!(
                    "must be between {MIN_INSTALL_SNAPSHOT_TIMEOUT_SECS} and \
                     {MAX_INSTALL_SNAPSHOT_TIMEOUT_SECS} seconds"
                ),
            });
        }
        if !(MIN_SNAPSHOT_CHUNK_TIMEOUT_SECS..=MAX_SNAPSHOT_CHUNK_TIMEOUT_SECS)
            .contains(&self.cluster.snapshot_chunk_timeout_secs)
        {
            return Err(ConfigError::Value {
                key: "cluster.snapshot_chunk_timeout_secs".to_owned(),
                message: format!(
                    "must be between {MIN_SNAPSHOT_CHUNK_TIMEOUT_SECS} and \
                     {MAX_SNAPSHOT_CHUNK_TIMEOUT_SECS} seconds"
                ),
            });
        }
        if !(MIN_SNAPSHOT_TRANSFER_TIMEOUT_SECS..=MAX_SNAPSHOT_TRANSFER_TIMEOUT_SECS)
            .contains(&self.cluster.snapshot_transfer_timeout_secs)
        {
            return Err(ConfigError::Value {
                key: "cluster.snapshot_transfer_timeout_secs".to_owned(),
                message: format!(
                    "must be between {MIN_SNAPSHOT_TRANSFER_TIMEOUT_SECS} and \
                     {MAX_SNAPSHOT_TRANSFER_TIMEOUT_SECS} seconds"
                ),
            });
        }
        if self.cluster.snapshot_chunk_timeout_secs > self.cluster.snapshot_transfer_timeout_secs {
            return Err(ConfigError::Value {
                key: "cluster.snapshot_chunk_timeout_secs".to_owned(),
                message: "must not exceed cluster.snapshot_transfer_timeout_secs".to_owned(),
            });
        }
        Ok(())
    }

    fn from_file(path: &Path) -> Result<Config, ConfigError> {
        let raw = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        toml::from_str(&raw).map_err(|source| ConfigError::Parse {
            path: path.to_owned(),
            source: Box::new(source),
        })
    }

    /// Resolve HTTPS after the ordinary environment selects the final data_dir.
    pub fn resolve_https(&mut self, overrides: https::HttpsOverrides) -> Result<(), ConfigError> {
        let mut saved =
            https::HttpsSettings::read(&self.storage.data_dir, self.server.https.clone())?;
        saved.settings = saved.settings.normalize_saved(self.server.bind.ip());
        self.server.https = overrides.apply(saved.settings.clone(), self.server.bind.ip())?;
        self.server.https.validate_ports(self)?;
        self.https_local = Some(https::HttpsLocalConfig { saved, overrides });
        Ok(())
    }

    fn apply_env(&mut self) -> Result<(), ConfigError> {
        if let Some(name) = env_var("PLURX_SERVER_NAME") {
            self.server.name = name;
        }
        if let Some(bind) = env_var("PLURX_BIND") {
            self.server.bind = bind.parse().map_err(|_| ConfigError::Env {
                var: "PLURX_BIND".to_owned(),
                message: format!("`{bind}` is not a socket address (e.g. 0.0.0.0:{DEFAULT_PORT})"),
            })?;
        }
        if let Some(port) = env_var("PLURX_JELLYFIN_PORT") {
            self.server.jellyfin_port = port.parse().map_err(|_| ConfigError::Env {
                var: "PLURX_JELLYFIN_PORT".to_owned(),
                message: format!(
                    "`{port}` is not a port number (e.g. {DEFAULT_JELLYFIN_PORT}, or 0 for off)"
                ),
            })?;
        }
        if let Some(value) = env_var("PLURX_TRUSTED_PROXIES") {
            self.server.trusted_proxies = value
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(|entry| {
                    entry.parse().map_err(|_| ConfigError::Env {
                        var: "PLURX_TRUSTED_PROXIES".to_owned(),
                        message: format!("`{entry}` is not an IP network (for example 10.0.0.0/8)"),
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
        }
        if let Some(dir) = env_var("PLURX_DATA_DIR") {
            self.storage.data_dir = PathBuf::from(dir);
        }
        if let Some(dir) = env_var("PLURX_CACHE_DIR") {
            self.storage.cache_dir = PathBuf::from(dir);
        }
        if let Some(dir) = env_var("PLURX_TRANSCODE_DIR") {
            self.storage.transcode_dir = PathBuf::from(dir);
        }
        if let Some(path) = env_var("PLURX_CREDENTIAL_KEY_FILE") {
            self.cluster.credential_key_file = PathBuf::from(path);
        }
        if let Some(path) = env_var("PLURX_SHARED_CACHE_DIR") {
            self.cluster.shared_cache_dir = PathBuf::from(path);
        }
        if let Some(id) = env_var("PLURX_SHARED_CACHE_ID") {
            self.cluster.shared_cache_id = id;
        }
        if let Some(value) = env_var("PLURX_CLUSTER_BOUNDED_REPLICA_READS") {
            self.cluster.bounded_replica_reads = value.parse().map_err(|_| ConfigError::Env {
                var: "PLURX_CLUSTER_BOUNDED_REPLICA_READS".to_owned(),
                message: "must be `true` or `false`".to_owned(),
            })?;
        }
        if let Some(value) = env_var("PLURX_CLUSTER_BOUNDED_REPLICA_MAX_LAG_ENTRIES") {
            self.cluster.bounded_replica_max_lag_entries =
                value.parse().map_err(|_| ConfigError::Env {
                    var: "PLURX_CLUSTER_BOUNDED_REPLICA_MAX_LAG_ENTRIES".to_owned(),
                    message: "must be an integer from 0 through 10000".to_owned(),
                })?;
        }
        if let Some(value) = env_var("PLURX_SCAN_PRUNE_PERCENT") {
            self.storage.scan_prune_percent = value.parse().map_err(|_| ConfigError::Env {
                var: "PLURX_SCAN_PRUNE_PERCENT".to_owned(),
                message: format!("`{value}` is not an integer from 0 through 100"),
            })?;
        }
        if let Some(value) = env_var("PLURX_CLUSTER_READ_POOL_SIZE") {
            self.cluster.read_pool_size = value.parse().map_err(|_| ConfigError::Env {
                var: "PLURX_CLUSTER_READ_POOL_SIZE".to_owned(),
                message: format!("`{value}` is not an integer from 1 through 16"),
            })?;
        }
        apply_snapshot_cadence_env(
            &mut self.cluster,
            env_var("PLURX_CLUSTER_LOGS_UNTIL_SNAPSHOT"),
        )?;
        apply_install_snapshot_timeout_env(
            &mut self.cluster,
            env_var("PLURX_CLUSTER_INSTALL_SNAPSHOT_TIMEOUT_SECS"),
        )?;
        apply_snapshot_chunk_timeout_env(
            &mut self.cluster,
            env_var("PLURX_CLUSTER_SNAPSHOT_CHUNK_TIMEOUT_SECS"),
        )?;
        apply_snapshot_transfer_timeout_env(
            &mut self.cluster,
            env_var("PLURX_CLUSTER_SNAPSHOT_TRANSFER_TIMEOUT_SECS"),
        )?;
        Ok(())
    }
}

fn apply_snapshot_chunk_timeout_env(
    cluster: &mut ClusterConfig,
    value: Option<String>,
) -> Result<(), ConfigError> {
    if let Some(value) = value {
        cluster.snapshot_chunk_timeout_secs = value.parse().map_err(|_| ConfigError::Env {
            var: "PLURX_CLUSTER_SNAPSHOT_CHUNK_TIMEOUT_SECS".to_owned(),
            message: format!(
                "`{value}` is not an integer from {MIN_SNAPSHOT_CHUNK_TIMEOUT_SECS} through \
                 {MAX_SNAPSHOT_CHUNK_TIMEOUT_SECS}"
            ),
        })?;
    }
    Ok(())
}

fn apply_snapshot_cadence_env(
    cluster: &mut ClusterConfig,
    value: Option<String>,
) -> Result<(), ConfigError> {
    if let Some(value) = value {
        cluster.logs_until_snapshot = value.parse().map_err(|_| ConfigError::Env {
            var: "PLURX_CLUSTER_LOGS_UNTIL_SNAPSHOT".to_owned(),
            message: "must be an integer from 1000 through 200000".to_owned(),
        })?;
    }
    Ok(())
}

fn apply_snapshot_transfer_timeout_env(
    cluster: &mut ClusterConfig,
    value: Option<String>,
) -> Result<(), ConfigError> {
    if let Some(value) = value {
        cluster.snapshot_transfer_timeout_secs = value.parse().map_err(|_| ConfigError::Env {
            var: "PLURX_CLUSTER_SNAPSHOT_TRANSFER_TIMEOUT_SECS".to_owned(),
            message: format!(
                "`{value}` is not an integer from {MIN_SNAPSHOT_TRANSFER_TIMEOUT_SECS} through \
                 {MAX_SNAPSHOT_TRANSFER_TIMEOUT_SECS}"
            ),
        })?;
    }
    Ok(())
}

fn apply_install_snapshot_timeout_env(
    cluster: &mut ClusterConfig,
    value: Option<String>,
) -> Result<(), ConfigError> {
    if let Some(value) = value {
        cluster.install_snapshot_timeout_secs = value.parse().map_err(|_| ConfigError::Env {
            var: "PLURX_CLUSTER_INSTALL_SNAPSHOT_TIMEOUT_SECS".to_owned(),
            message: format!(
                "`{value}` is not an integer from {MIN_INSTALL_SNAPSHOT_TIMEOUT_SECS} through \
                 {MAX_INSTALL_SNAPSHOT_TIMEOUT_SECS}"
            ),
        })?;
    }
    Ok(())
}

fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Jellyfin clients given only a host assume port 8096 at the root. The
    /// extra listener follows the main bind address, so a loopback-only
    /// proxy install stays loopback-only, and can be moved or turned off.
    #[test]
    fn jellyfin_standard_port_follows_the_bind_address_and_can_be_turned_off() {
        let mut server = ServerConfig::default();
        assert_eq!(
            server.jellyfin_bind(),
            Some(SocketAddr::from(([0, 0, 0, 0], DEFAULT_JELLYFIN_PORT)))
        );
        server.bind = "127.0.0.1:32400".parse().expect("bind");
        assert_eq!(
            server.jellyfin_bind(),
            Some("127.0.0.1:8096".parse().expect("loopback"))
        );
        server.jellyfin_port = 32400;
        assert_eq!(
            server.jellyfin_bind(),
            None,
            "the main port already serves it"
        );
        server.jellyfin_port = 0;
        assert_eq!(server.jellyfin_bind(), None);
        let parsed: Config = toml::from_str("[server]\njellyfin_port = 18096\n").expect("toml");
        assert_eq!(parsed.server.jellyfin_port, 18096);
    }

    /// The complaint this pins: every server read "plurx" in a client's
    /// Settings because the shipped default was shown as if it were a name.
    #[test]
    fn the_default_server_name_gives_way_to_the_machine_hostname() {
        assert_eq!(server_display_name("plurx", Some("lab6")), "lab6");
        assert_eq!(server_display_name("PLURX", Some("lab6")), "lab6");
        assert_eq!(server_display_name("  ", Some("lab6")), "lab6");
        assert_eq!(server_display_name("plurx", Some("  ")), "plurx");
        assert_eq!(server_display_name("plurx", None), "plurx");
    }

    #[test]
    fn an_operator_chosen_server_name_is_kept() {
        assert_eq!(
            server_display_name(" Living Room ", Some("lab6")),
            "Living Room"
        );
        assert_eq!(server_display_name("Living Room", None), "Living Room");
        assert!(!is_default_server_name("plurx-two"));
    }

    #[test]
    fn defaults_are_sane() {
        let config = Config::default();
        assert_eq!(config.server.bind.port(), DEFAULT_PORT);
        assert_eq!(config.server.name, "plurx");
        assert!(config.server.trusted_proxies.is_empty());
        assert_eq!(config.storage.data_dir, PathBuf::from("./data"));
        assert!(config.storage.cache_dir.as_os_str().is_empty());
        assert!(config.storage.transcode_dir.as_os_str().is_empty());
        assert_eq!(
            config.storage.scan_prune_percent,
            DEFAULT_SCAN_PRUNE_PERCENT
        );
        assert_eq!(config.cluster.raft_bind.port(), DEFAULT_RAFT_PORT);
        assert_eq!(config.cluster.api_bind.port(), DEFAULT_CLUSTER_API_PORT);
        assert!(config.cluster.join_url.is_empty());
        assert!(config.cluster.artwork_url.is_empty());
        assert!(config.cluster.client_url.is_empty());
        assert!(config.cluster.bounded_replica_reads);
        assert_eq!(
            config.cluster.bounded_replica_max_lag_entries,
            DEFAULT_BOUNDED_REPLICA_MAX_LAG_ENTRIES
        );
        assert_eq!(config.cluster.read_pool_size, 4);
        assert_eq!(
            config.cluster.snapshot_chunk_timeout_secs,
            DEFAULT_SNAPSHOT_CHUNK_TIMEOUT_SECS
        );
        assert_eq!(
            config.cluster.snapshot_transfer_timeout_secs,
            DEFAULT_SNAPSHOT_TRANSFER_TIMEOUT_SECS
        );
        assert_eq!(
            config.cluster.install_snapshot_timeout_secs,
            DEFAULT_INSTALL_SNAPSHOT_TIMEOUT_SECS
        );
    }

    #[test]
    fn file_overrides_defaults_and_rejects_unknown_keys() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("plurx.toml");

        std::fs::write(
            &path,
            "[server]\nname = \"den\"\nbind = \"127.0.0.1:9999\"\ntrusted_proxies = [\"10.0.0.0/8\"]\n",
        )
        .expect("write config");
        let config = Config::load(Some(&path)).expect("load");
        assert_eq!(config.server.name, "den");
        assert_eq!(config.server.bind.port(), 9999);
        assert_eq!(config.server.trusted_proxies[0].to_string(), "10.0.0.0/8");
        // Unspecified sections keep defaults.
        assert_eq!(config.storage.data_dir, PathBuf::from("./data"));

        std::fs::write(&path, "[server]\nnmae = \"typo\"\n").expect("write config");
        assert!(matches!(
            Config::load(Some(&path)),
            Err(ConfigError::Parse { .. })
        ));
    }

    #[test]
    fn cluster_section_tolerates_future_keys_without_weakening_existing_sections() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("plurx.toml");

        std::fs::write(
            &path,
            "[cluster]\nraft_bind = \"127.0.0.1:42401\"\nsome_future_key = 1\n",
        )
        .expect("write future cluster config");
        let config = Config::load(Some(&path)).expect("future cluster key is tolerated");
        assert_eq!(config.cluster.raft_bind.port(), 42401);

        std::fs::write(
            &path,
            "[cluster]\nsome_future_key = 1\n[server]\nnmae = \"typo\"\n",
        )
        .expect("write strict server config");
        assert!(matches!(
            Config::load(Some(&path)),
            Err(ConfigError::Parse { .. })
        ));
    }

    #[test]
    fn explicit_missing_path_errors() {
        assert!(matches!(
            Config::load(Some(Path::new("/nonexistent/plurx.toml"))),
            Err(ConfigError::Read { .. })
        ));
    }

    #[test]
    fn scan_prune_percentage_is_bounded() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("plurx.toml");
        std::fs::write(&path, "[storage]\nscan_prune_percent = 101\n").expect("write config");
        assert!(matches!(
            Config::load(Some(&path)),
            Err(ConfigError::Value { key, .. }) if key == "storage.scan_prune_percent"
        ));
    }

    #[test]
    fn shared_cache_mount_and_identity_are_paired_and_rollback_safe() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("plurx.toml");
        std::fs::write(
            &path,
            "[cluster]\nshared_cache_dir = \"/srv/plurx-shared\"\nshared_cache_id = \"media-a\"\nfuture_shared_cache_knob = true\n",
        )
        .expect("write shared config");
        let config = Config::load(Some(&path)).expect("paired shared cache config");
        assert_eq!(
            config.cluster.shared_cache_dir,
            PathBuf::from("/srv/plurx-shared")
        );
        assert_eq!(config.cluster.shared_cache_id, "media-a");

        std::fs::write(
            &path,
            "[cluster]\nshared_cache_dir = \"/srv/plurx-shared\"\n",
        )
        .expect("write unpaired path");
        assert!(matches!(
            Config::load(Some(&path)),
            Err(ConfigError::Value { key, .. }) if key == "cluster.shared_cache_dir"
        ));

        std::fs::write(
            &path,
            "[cluster]\nshared_cache_dir = \"/srv/plurx-shared\"\nshared_cache_id = \"unsafe/id\"\n",
        )
        .expect("write invalid identity");
        assert!(matches!(
            Config::load(Some(&path)),
            Err(ConfigError::Value { key, .. }) if key == "cluster.shared_cache_id"
        ));
    }

    #[test]
    fn bounded_replica_lag_budget_is_bounded() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("plurx.toml");
        std::fs::write(
            &path,
            "[cluster]\nbounded_replica_max_lag_entries = 10001\n",
        )
        .expect("write config");
        assert!(matches!(
            Config::load(Some(&path)),
            Err(ConfigError::Value { key, .. })
                if key == "cluster.bounded_replica_max_lag_entries"
        ));
    }

    #[test]
    fn storage_roots_and_read_pool_load_with_compatibility_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("plurx.toml");
        for size in [1, 4, 8, 16] {
            std::fs::write(
                &path,
                format!(
                    "[storage]\ncache_dir = \"/cache\"\ntranscode_dir = \"/scratch\"\n\
                     [cluster]\nread_pool_size = {size}\n"
                ),
            )
            .expect("write split storage config");
            let config = Config::load(Some(&path)).expect("load split storage config");
            assert_eq!(config.storage.cache_dir, PathBuf::from("/cache"));
            assert_eq!(config.storage.transcode_dir, PathBuf::from("/scratch"));
            assert_eq!(config.cluster.read_pool_size, size);
        }

        for size in [0, 17] {
            std::fs::write(&path, format!("[cluster]\nread_pool_size = {size}\n"))
                .expect("write invalid read pool");
            assert!(matches!(
                Config::load(Some(&path)),
                Err(ConfigError::Value { key, .. }) if key == "cluster.read_pool_size"
            ));
        }
    }

    #[test]
    fn snapshot_cadence_loads_default_and_validates_the_documented_range() {
        assert_eq!(ClusterConfig::default().logs_until_snapshot, 10_000);
        let mut cluster = ClusterConfig::default();
        apply_snapshot_cadence_env(&mut cluster, None).expect("absent override preserves default");
        assert_eq!(cluster.logs_until_snapshot, 10_000);
        apply_snapshot_cadence_env(&mut cluster, Some("200000".into()))
            .expect("parse cadence override");
        assert_eq!(cluster.logs_until_snapshot, 200_000);
        assert!(
            matches!(apply_snapshot_cadence_env(&mut cluster, Some("not-an-integer".into())), Err(ConfigError::Env { var, .. }) if var == "PLURX_CLUSTER_LOGS_UNTIL_SNAPSHOT")
        );
        let dir = tempfile::tempdir().expect("config fixture");
        let path = dir.path().join("plurx.toml");
        for entries in [1_000, 10_000, 200_000] {
            std::fs::write(
                &path,
                format!("[cluster]\nlogs_until_snapshot = {entries}\n"),
            )
            .expect("write config");
            assert_eq!(
                Config::load(Some(&path))
                    .expect("valid cadence")
                    .cluster
                    .logs_until_snapshot,
                entries
            );
        }
        for entries in [0, 999, 200_001] {
            std::fs::write(
                &path,
                format!("[cluster]\nlogs_until_snapshot = {entries}\n"),
            )
            .expect("write config");
            assert!(
                matches!(Config::load(Some(&path)), Err(ConfigError::Value { key, .. }) if key == "cluster.logs_until_snapshot")
            );
        }
    }

    #[test]
    fn snapshot_install_timeout_is_bounded_and_env_values_are_parsed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("plurx.toml");

        for seconds in [
            MIN_INSTALL_SNAPSHOT_TIMEOUT_SECS,
            DEFAULT_INSTALL_SNAPSHOT_TIMEOUT_SECS,
            MAX_INSTALL_SNAPSHOT_TIMEOUT_SECS,
        ] {
            std::fs::write(
                &path,
                format!("[cluster]\ninstall_snapshot_timeout_secs = {seconds}\n"),
            )
            .expect("write valid snapshot timeout");
            let config = Config::load(Some(&path)).expect("load valid snapshot timeout");
            assert_eq!(config.cluster.install_snapshot_timeout_secs, seconds);
        }

        for seconds in [
            MIN_INSTALL_SNAPSHOT_TIMEOUT_SECS - 1,
            MAX_INSTALL_SNAPSHOT_TIMEOUT_SECS + 1,
        ] {
            std::fs::write(
                &path,
                format!("[cluster]\ninstall_snapshot_timeout_secs = {seconds}\n"),
            )
            .expect("write invalid snapshot timeout");
            assert!(matches!(
                Config::load(Some(&path)),
                Err(ConfigError::Value { key, .. })
                    if key == "cluster.install_snapshot_timeout_secs"
            ));
        }

        let mut cluster = ClusterConfig::default();
        apply_install_snapshot_timeout_env(&mut cluster, Some("300".to_owned()))
            .expect("parse environment override");
        assert_eq!(cluster.install_snapshot_timeout_secs, 300);
        assert!(matches!(
            apply_install_snapshot_timeout_env(&mut cluster, Some("fast".to_owned())),
            Err(ConfigError::Env { var, .. })
                if var == "PLURX_CLUSTER_INSTALL_SNAPSHOT_TIMEOUT_SECS"
        ));
    }

    #[test]
    fn snapshot_chunk_and_transfer_timeouts_validate_bounds_and_relationship() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("plurx.toml");

        for (key, values) in [
            (
                "snapshot_chunk_timeout_secs",
                [
                    MIN_SNAPSHOT_CHUNK_TIMEOUT_SECS,
                    DEFAULT_SNAPSHOT_CHUNK_TIMEOUT_SECS,
                    MAX_SNAPSHOT_CHUNK_TIMEOUT_SECS,
                ],
            ),
            (
                "snapshot_transfer_timeout_secs",
                [
                    MIN_SNAPSHOT_TRANSFER_TIMEOUT_SECS,
                    DEFAULT_SNAPSHOT_TRANSFER_TIMEOUT_SECS,
                    MAX_SNAPSHOT_TRANSFER_TIMEOUT_SECS,
                ],
            ),
        ] {
            for seconds in values {
                std::fs::write(&path, format!("[cluster]\n{key} = {seconds}\n"))
                    .expect("write valid snapshot budget");
                Config::load(Some(&path)).expect("load valid snapshot budget");
            }
        }

        for (key, seconds) in [
            (
                "snapshot_chunk_timeout_secs",
                MIN_SNAPSHOT_CHUNK_TIMEOUT_SECS - 1,
            ),
            (
                "snapshot_chunk_timeout_secs",
                MAX_SNAPSHOT_CHUNK_TIMEOUT_SECS + 1,
            ),
            (
                "snapshot_transfer_timeout_secs",
                MIN_SNAPSHOT_TRANSFER_TIMEOUT_SECS - 1,
            ),
            (
                "snapshot_transfer_timeout_secs",
                MAX_SNAPSHOT_TRANSFER_TIMEOUT_SECS + 1,
            ),
        ] {
            std::fs::write(&path, format!("[cluster]\n{key} = {seconds}\n"))
                .expect("write invalid snapshot budget");
            assert!(matches!(
                Config::load(Some(&path)),
                Err(ConfigError::Value { key: rejected, .. }) if rejected == format!("cluster.{key}")
            ));
        }

        std::fs::write(
            &path,
            format!("[cluster]\nsnapshot_transfer_timeout_secs = {}\n", u64::MAX),
        )
        .expect("write overflowing millisecond conversion candidate");
        assert!(matches!(
            Config::load(Some(&path)),
            Err(ConfigError::Parse { .. })
        ));

        std::fs::write(
            &path,
            "[cluster]\nsnapshot_chunk_timeout_secs = 300\n\
             snapshot_transfer_timeout_secs = 60\n",
        )
        .expect("write invalid snapshot relationship");
        assert!(matches!(
            Config::load(Some(&path)),
            Err(ConfigError::Value { key, .. }) if key == "cluster.snapshot_chunk_timeout_secs"
        ));
    }

    #[test]
    fn snapshot_budget_env_overrides_are_parsed_and_empty_values_do_not_override() {
        let mut cluster = ClusterConfig::default();
        apply_snapshot_chunk_timeout_env(&mut cluster, Some("45".to_owned()))
            .expect("parse chunk override");
        apply_snapshot_transfer_timeout_env(&mut cluster, Some("900".to_owned()))
            .expect("parse transfer override");
        assert_eq!(cluster.snapshot_chunk_timeout_secs, 45);
        assert_eq!(cluster.snapshot_transfer_timeout_secs, 900);

        apply_snapshot_chunk_timeout_env(&mut cluster, None).expect("ignore empty chunk override");
        apply_snapshot_transfer_timeout_env(&mut cluster, None)
            .expect("ignore empty transfer override");
        assert_eq!(cluster.snapshot_chunk_timeout_secs, 45);
        assert_eq!(cluster.snapshot_transfer_timeout_secs, 900);

        assert!(matches!(
            apply_snapshot_chunk_timeout_env(&mut cluster, Some("fast".to_owned())),
            Err(ConfigError::Env { var, .. })
                if var == "PLURX_CLUSTER_SNAPSHOT_CHUNK_TIMEOUT_SECS"
        ));
        assert!(matches!(
            apply_snapshot_transfer_timeout_env(&mut cluster, Some("forever".to_owned())),
            Err(ConfigError::Env { var, .. })
                if var == "PLURX_CLUSTER_SNAPSHOT_TRANSFER_TIMEOUT_SECS"
        ));
    }
    #[test]
    fn sharing_listener_profile_keeps_host_loopback_and_explicit_bridge_separate() {
        let mut network = SharingNetworkConfig::default();
        assert!(network.listener_bind_is_allowed());
        network.bind = "0.0.0.0:32444".parse().expect("wildcard");
        assert!(!network.listener_bind_is_allowed());
        network.listener_profile = SharingListenerProfile::DockerBridge;
        assert!(
            !network.listener_bind_is_allowed(),
            "host-interface egress is not bridge config"
        );
        network.egress = SharingEgressConfig::LocalAddress {
            address: "172.30.44.2".parse().expect("container address"),
        };
        assert_eq!(
            network.listener_bind_is_allowed(),
            cfg!(target_os = "linux")
        );
        network.bind = "192.168.1.2:32444".parse().expect("foreign address");
        assert!(!network.listener_bind_is_allowed());
        network.bind = "0.0.0.0:0".parse().expect("ephemeral bind");
        assert!(!network.listener_bind_is_allowed());
        network.bind = "0.0.0.0:32444".parse().expect("wildcard");
        for address in ["0.0.0.0", "127.0.0.1", "100.127.90.2", "8.8.8.8", "::1"] {
            network.egress = SharingEgressConfig::LocalAddress {
                address: address.parse().expect("address"),
            };
            assert!(!network.listener_bind_is_allowed());
        }
        let parsed: SharingNetworkConfig = toml::from_str(
            "listener_profile = \"docker_bridge\"\nbind = \"0.0.0.0:32444\"\n[egress]\nmode = \"local_address\"\naddress = \"172.30.44.2\"\n"
        ).expect("explicit node-local bridge config");
        assert_eq!(
            parsed.listener_profile,
            SharingListenerProfile::DockerBridge
        );
        assert_eq!(parsed.listener_bind_is_allowed(), cfg!(target_os = "linux"));
    }
}
