//! Crash-safe preparation for the one-time SQLite-to-Hiqlite import.
//!
//! The coordinator keeps SQLite authoritative until a fully imported one-voter
//! target has a durable completion marker. It then stops that voter, renames
//! the target atomically, fsyncs the data directory, and reopens the active
//! target before the daemon may start producers or bind HTTP.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(feature = "hiqlite-store")]
use std::borrow::Cow;
#[cfg(feature = "hiqlite-store")]
use std::collections::BTreeMap;
use std::collections::BTreeSet;
#[cfg(feature = "hiqlite-store")]
use std::io::Seek;
#[cfg(feature = "hiqlite-store")]
use std::net::{IpAddr, SocketAddr};
#[cfg(feature = "hiqlite-store")]
use std::sync::Arc;
#[cfg(feature = "hiqlite-store")]
use std::sync::OnceLock;

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
#[cfg(all(unix, feature = "hiqlite-store"))]
use std::os::unix::fs::PermissionsExt;

#[cfg(feature = "hiqlite-store")]
use futures_util::StreamExt;
use rusqlite::backup::Backup;
#[cfg(feature = "hiqlite-store")]
use rusqlite::OptionalExtension;
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};

use crate::error::StoreError;
use crate::store::{
    SqliteImportTableDigest, AUTH_SCHEMA_MIGRATION_SOURCE, AUTH_SCHEMA_VERSION,
    SQLITE_SCHEMA_VERSION,
};

use super::membership_types::ClusterRole;
#[cfg(feature = "hiqlite-store")]
use crate::config::{
    Config, DEFAULT_INSTALL_SNAPSHOT_TIMEOUT_SECS, DEFAULT_SNAPSHOT_CHUNK_TIMEOUT_SECS,
    DEFAULT_SNAPSHOT_TRANSFER_TIMEOUT_SECS,
};
#[cfg(feature = "hiqlite-store")]
use crate::secrets::{self, CredentialKey, SealedRowCensus};
#[cfg(feature = "hiqlite-store")]
use crate::store::{
    AppliedView, CatalogueReader, HiqliteAuthStore, PlexAccountStore, SettingsStore, SharingStore,
    SqliteImportReport, SqliteStore, Store, TraktStore, AUTH_SCHEMA_BASELINE_VERSION,
};
#[cfg(feature = "hiqlite-store")]
use hiqlite::tls::ServerTlsConfig;
#[cfg(feature = "hiqlite-store")]
use hiqlite::{Client, LocalSnapshotTransportStatus, Node, NodeConfig};
use serde::{Deserialize, Serialize};

#[cfg(feature = "hiqlite-store")]
use super::membership::{
    decode_join_token, join_token_digest, local_membership_version,
    local_membership_version_matches_role, ActivitySigningKey, ClusterPeer, FinalizeJoinRequest,
    JoinSecrets, JoinToken, LocalMembership, MembershipManager, RedeemJoinRequest,
};

pub const SQLITE_FILENAME: &str = "plurx.db";
pub const MIGRATION_DIRNAME: &str = "migration";
pub const HIQLITE_INCOMING_DIRNAME: &str = "hiqlite.incoming";
pub const HIQLITE_ACTIVE_DIRNAME: &str = "hiqlite";
pub const ACTIVATION_MARKER_FILENAME: &str = "activation.json";
/// Breadcrumb proving this data directory already handed authority to Hiqlite.
///
/// It lives beside `plurx.db` rather than inside the target, because its whole
/// job is to survive the target's disappearance.
pub const ACTIVATED_SOURCE_FILENAME: &str = "hiqlite-activated.json";

/// Portable backup format written by a running voter and consumed by the
/// offline restore command. It deliberately contains no cluster secrets.
#[cfg(feature = "hiqlite-store")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterBackupManifest {
    pub schema_version: u32,
    pub cluster_id: String,
    pub node_id: String,
    pub built_at_unix_ms: i64,
    pub binary_version: String,
    pub replicated_schema_version: i64,
    pub raft_cut: ClusterBackupRaftCut,
    pub image_sha256: String,
    pub image_bytes: u64,
    pub integrity_check: String,
    pub table_counts: BTreeMap<String, u64>,
    pub credential_key_id: Option<String>,
}

#[cfg(feature = "hiqlite-store")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterBackupRaftCut {
    pub term: u64,
    pub index: u64,
    pub voters: Vec<u64>,
    pub learners: Vec<u64>,
}

/// Operator-visible result of an offline archive verification or restore.
#[cfg(feature = "hiqlite-store")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterRestoreReport {
    pub cluster_id: String,
    pub source_built_at_unix_ms: i64,
    pub node_id: Option<String>,
    pub remapped_files: u64,
    pub remapped_libraries: u64,
    pub remapped_dvr_recordings: u64,
    pub verified_only: bool,
}
#[cfg(feature = "hiqlite-store")]
const ACTIVATION_ATTEMPT_FILENAME: &str = "hiqlite-activation.in-progress";
#[cfg(feature = "hiqlite-store")]
const RAFT_SECRET_FILENAME: &str = "secret_raft";
#[cfg(feature = "hiqlite-store")]
const API_SECRET_FILENAME: &str = "secret_api";
#[cfg(feature = "hiqlite-store")]
const ACTIVITY_SIGNING_KEY_FILENAME: &str = "activity_http_signing_key";
#[cfg(feature = "hiqlite-store")]
pub const HIQLITE_DATABASE_FILENAME: &str = "plurx.db";
#[cfg(feature = "hiqlite-store")]
const DAEMON_LOCK_FILENAME: &str = ".plurxd.lock";
#[cfg(feature = "hiqlite-store")]
const LOCAL_MEMBERSHIP_FILENAME: &str = "membership.json";
#[cfg(feature = "hiqlite-store")]
const HIQLITE_READDRESS_BACKUP_DIRNAME: &str = "hiqlite.before-readdress";
#[cfg(feature = "hiqlite-store")]
const HIQLITE_READDRESS_MARKER_FILENAME: &str = "hiqlite-readdress.json";
#[cfg(feature = "hiqlite-store")]
const HIQLITE_HEALTH_TIMEOUT: Duration = crate::cluster::timing::startup::HIQLITE_HEALTH_TIMEOUT;
#[cfg(feature = "hiqlite-store")]
const MEMBERSHIP_ADMISSION_TIMEOUT: Duration =
    crate::cluster::timing::startup::MEMBERSHIP_ADMISSION_TIMEOUT;
#[cfg(feature = "hiqlite-store")]
const SNAPSHOT_CATCHUP_GRACE: Duration = crate::cluster::timing::startup::SNAPSHOT_CATCHUP_GRACE;
#[cfg(feature = "hiqlite-store")]
const CLOCK_REFUSAL_RETRY_INTERVAL: Duration =
    crate::cluster::timing::clock::CLOCK_REFUSAL_RETRY_INTERVAL;
#[cfg(feature = "hiqlite-store")]
const CLOCK_PROMOTION_RESERVE: Duration = crate::cluster::timing::clock::CLOCK_PROMOTION_RESERVE;
#[cfg(feature = "hiqlite-store")]
const CLOCK_JOIN_FINALIZE_WAIT: Duration = crate::cluster::timing::clock::CLOCK_JOIN_FINALIZE_WAIT;
#[cfg(feature = "hiqlite-store")]
const JOIN_CONNECT_TIMEOUT: Duration = crate::cluster::timing::startup::JOIN_CONNECT_TIMEOUT;
#[cfg(feature = "hiqlite-store")]
const JOIN_TOTAL_TIMEOUT: Duration = crate::cluster::timing::startup::JOIN_TOTAL_TIMEOUT;
#[cfg(feature = "hiqlite-store")]
const JOIN_ERROR_MAX_BYTES: u64 = 4 * 1024 * 1024;
// OpenRaft gives an AppendEntries RPC one heartbeat interval. Once a leader is
// running this Hiqlite transport it lets that RPC use the whole hard deadline,
// and this 800 ms window admits the observed 600-700 ms durable crash-recovery
// responses. OpenRaft's idle heartbeat poll is at most 3/2 of this value
// (1,200 ms), still below the previous release's 1,500 ms election floor, so
// cleanly stopped voters remain safe during a rolling update or rollback. A
// crash-recovering majority needs a coordinated update: an old leader still
// owns the old 375 ms sender deadline and cannot be fixed by its new follower.
#[cfg(feature = "hiqlite-store")]
const HIQLITE_HEARTBEAT_INTERVAL_MS: u64 =
    crate::cluster::timing::raft::HIQLITE_HEARTBEAT_INTERVAL_MS;
#[cfg(feature = "hiqlite-store")]
const HIQLITE_ELECTION_TIMEOUT_MIN_MS: u64 =
    crate::cluster::timing::raft::HIQLITE_ELECTION_TIMEOUT_MIN_MS;
#[cfg(feature = "hiqlite-store")]
const HIQLITE_ELECTION_TIMEOUT_MAX_MS: u64 =
    crate::cluster::timing::raft::HIQLITE_ELECTION_TIMEOUT_MAX_MS;
/// Accepted end-to-end window for an exact-state write to survive leader loss.
#[cfg(feature = "hiqlite-store")]
pub(crate) const REPLICATED_LEADER_RECOVERY_BUDGET: Duration =
    crate::cluster::timing::raft::REPLICATED_LEADER_RECOVERY_BUDGET;
/// Hiqlite Raft WAL segment size used by every plurx voter.
///
/// Hiqlite 0.14 accepts one serialized Raft entry up to `wal_size - 34` bytes:
/// its WAL writer subtracts the fixed segment metadata before checking each
/// entry independently. The 16 MiB segment therefore leaves 16,777,182 usable
/// bytes. OpenRaft's configured `max_payload_entries = 128` limits the number
/// of entries in one append request, not the size of an individual entry, and
/// Hiqlite carries that request in a WebSocket binary frame whose length field
/// supports this size without a smaller application cap.
///
/// Import transactions deliberately stay far below the usable entry capacity
/// at the replication-time ceiling measured before this headroom increase.
/// Keep all voters and import bounds tied to this constant so a retune cannot
/// make the contract exercise a different limit than production.
#[cfg(feature = "hiqlite-store")]
pub const HIQLITE_WAL_SIZE_BYTES: u32 = 16 * 1024 * 1024;
/// Bytes Hiqlite WAL 0.14 reserves before one serialized log entry.
#[cfg(feature = "hiqlite-store")]
const HIQLITE_WAL_SEGMENT_RESERVED_BYTES: usize = 34;
/// Largest serialized Raft entry accepted by the configured production WAL.
#[cfg(feature = "hiqlite-store")]
pub const HIQLITE_WAL_USABLE_PAYLOAD_BYTES: usize =
    HIQLITE_WAL_SIZE_BYTES as usize - HIQLITE_WAL_SEGMENT_RESERVED_BYTES;
const ACTIVATION_MARKER_VERSION: u32 = 1;
#[cfg(feature = "hiqlite-store")]
const ACTIVATION_FAILPOINT_ENV: &str = "PLURX_CLUSTER_ACTIVATION_FAILPOINT";
#[cfg(feature = "hiqlite-store")]
const ACTIVATION_CRASH_EXIT: i32 = 86;
/// How many source backups `migration/` keeps, newest first.
const MIGRATION_BACKUP_RETENTION: usize = 3;

/// Immutable source material for the row-import and parity phases.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedSqliteImport {
    pub source_path: PathBuf,
    pub backup_path: PathBuf,
    pub backup_sha256: String,
    pub schema_version: i64,
    pub cluster_id: String,
}

/// The durable proof that the incoming target passed the complete import gate.
///
/// This file is fsynced before the directory becomes active. Startup never
/// treats the presence of Hiqlite files alone as activation: a missing,
/// malformed, or identity-mismatched marker is an ambiguous target and fails
/// closed instead of silently falling back to stale SQLite state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivationMarker {
    pub marker_version: u32,
    pub cluster_id: String,
    pub source_backup_sha256: String,
    pub source_schema_version: i64,
    pub replicated_schema_version: i64,
    pub imported_rows: u64,
    pub table_hashes: Vec<SqliteImportTableDigest>,
    /// The role this particular data directory was admitted with.
    ///
    /// Old one-voter markers omit this field and are therefore the only
    /// markers for which a missing `membership.json` can still be upgraded as
    /// a voter. Every joined node writes it before the activation marker
    /// becomes authoritative, so losing the membership record can never turn
    /// a learner into a campaigning process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admitted_role: Option<ClusterRole>,
}

/// Crash-recovery record for the one-voter loopback-to-advertised transition.
///
/// Hiqlite 0.14 cannot replace a voter's address in-place. Before the first
/// peer is admitted, plurx therefore snapshots the state machine and rebuilds
/// only the single-node Raft metadata. This record makes the two directory
/// renames recoverable without ever falling back to the stale legacy source.
#[cfg(feature = "hiqlite-store")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ReaddressRecord {
    version: u32,
    membership: LocalMembership,
}

/// Record that this data directory already activated, kept outside the target.
///
/// The retained `plurx.db` is a rollback source, not a current one, and nothing
/// else can tell the two apart: a data directory that lost `hiqlite/` looks
/// exactly like one that never activated. Without this breadcrumb the next boot
/// would re-import the stale source and silently discard every write since
/// activation. It is written after the rename that made the target authoritative
/// and re-asserted on every later boot that opens one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivatedSourceRecord {
    pub cluster_id: String,
    pub source_backup_sha256: String,
}

/// Which durable backend the daemon selected for this boot.
#[cfg(feature = "hiqlite-store")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectedBackend {
    Replicated,
    /// One recovery boot after an interrupted activation. The attempt marker
    /// is consumed before this value is returned, so a later restart may retry.
    SqliteRecovery,
}

/// Store selection returned before daemon producers and listeners are built.
#[cfg(feature = "hiqlite-store")]
pub struct SelectedStore {
    pub store: Arc<dyn Store>,
    pub identity: super::ClusterIdentity,
    /// Node-local key used only by outbound credential consumers.
    pub credential_key: Arc<CredentialKey>,
    pub backend: SelectedBackend,
    membership: MembershipManager,
    replication: status::ReplicationMonitor,
    catalogue: CatalogueReader,
    applied: AppliedView,
    local_client: Option<Client>,
    source_schema_startup_consumed: bool,
    resource_custody_startup_consumed: bool,
    _daemon_lock: File,
}

#[cfg(feature = "hiqlite-store")]
impl SelectedStore {
    /// Startup-only custody inputs bound to this ACTUAL retained daemon lock.
    /// Call before scratch cleanup/probes and open on the blocking executor.
    /// Paths and installation context come from startup, never an RPC request.
    pub fn resource_custody_options(
        &mut self,
        data_dir: PathBuf,
        excluded_roots: Vec<PathBuf>,
        installation: crate::resource_custody::InstallationContext,
    ) -> Result<crate::resource_custody::OpenOptions, StoreError> {
        if self.resource_custody_startup_consumed {
            return Err(StoreError::Migration(
                "resource custody startup owner already consumed".into(),
            ));
        }
        self.resource_custody_startup_consumed = true;
        crate::resource_custody::OpenOptions::from_daemon_startup(
            data_dir,
            excluded_roots,
            installation,
            crate::adaptive_resources::runtime::daemon_owner(
                self.identity.node_id.clone(),
                self.identity.cluster_id.clone(),
            ),
            &self._daemon_lock,
        )
    }

    /// Keep the installation locked until this process exits, even after this
    /// store is shut down and dropped. For the daemon only.
    pub fn retain_daemon_lock_until_process_exit(&self) -> Result<(), StoreError> {
        crate::storage::native::retain_lock_until_process_exit(&self._daemon_lock)
    }

    /// Read-only watch-state replication projection for the server API.
    #[must_use]
    pub fn replication_monitor(&self) -> status::ReplicationMonitor {
        self.replication.clone()
    }

    /// Named consistency boundary for eligible catalogue requests.
    #[must_use]
    pub fn catalogue_reader(&self) -> CatalogueReader {
        self.catalogue.clone()
    }

    /// Node-local applied views of settings and media-session routes
    /// (playback-start E1).
    #[must_use]
    pub fn applied_view(&self) -> AppliedView {
        self.applied.clone()
    }

    /// Membership lifecycle and privacy-safe node health for the daemon API.
    #[must_use]
    pub fn membership_manager(&self) -> MembershipManager {
        self.membership.clone()
    }

    /// Embedded client used by node-local operations such as materializing a
    /// consistent Raft snapshot. Remote maintenance clients never receive it.
    #[must_use]
    pub fn local_client(&self) -> Option<Client> {
        self.local_client.clone()
    }

    /// Single-use startup coordinator. No State, listener or worker may exist
    /// when this is called; serving membership handles cannot invoke it.
    pub async fn prepare_source_schema_before_serving(&mut self) -> Result<bool, StoreError> {
        if self.source_schema_startup_consumed {
            return Err(StoreError::Migration(
                "Source schema startup phase was already consumed".to_owned(),
            ));
        }
        self.source_schema_startup_consumed = true;
        if self.backend != SelectedBackend::Replicated {
            return Ok(false);
        }
        self.membership
            .prepare_source_dispatch_before_serving()
            .await
            .map_err(|_| {
                StoreError::Migration("Source dispatch guard provisioning refused".to_owned())
            })?;
        self.membership
            .prepare_purpose_master(Arc::clone(&self.credential_key))
            .await
            .map_err(|_| StoreError::Migration("Source startup master proof refused".to_owned()))?;
        let ready = self
            .membership
            .coordinate_source_schema_startup()
            .await
            .map_err(|_| {
                StoreError::Migration(
                    "Source startup layout or intent settlement refused".to_owned(),
                )
            })?;
        let client = self.local_client.as_ref().ok_or_else(|| {
            StoreError::Migration("Source startup has no actual local replicated client".to_owned())
        })?;
        let committed = HiqliteAuthStore::committed_schema_version_for_client(client).await?;
        let active = self
            .membership
            .active_storage_root_for_startup()?
            .join(HIQLITE_ACTIVE_DIRNAME);
        let mut marker = read_activation_marker(&active)?;
        if marker.replicated_schema_version != committed {
            marker.replicated_schema_version = committed;
            write_activation_marker(&active, &marker)?;
            sync_directory(&active)?;
        }
        Ok(ready)
    }

    /// Finish daemon shutdown before the Tokio runtime tears down the voter.
    ///
    /// Hiqlite 0.14 drains Raft, the WAL, and the SQL writer before it reaches
    /// a known TLS-listener notification defect. `shutdown_voter` contains that
    /// final panic only after matching its exact message; it never substitutes
    /// process exit for the durable-writer drain.
    pub async fn shutdown(&self) -> Result<(), StoreError> {
        if let Some(client) = &self.local_client {
            shutdown_voter(client, true).await?;
        }
        Ok(())
    }
}

#[cfg(feature = "hiqlite-store")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActivationFailpoint {
    Quiescence,
    Incoming,
    Marker,
    Rename,
}

#[cfg(feature = "hiqlite-store")]
impl ActivationFailpoint {
    fn configured() -> Result<Option<Self>, StoreError> {
        let Some(value) = std::env::var(ACTIVATION_FAILPOINT_ENV)
            .ok()
            .filter(|value| !value.is_empty())
        else {
            return Ok(None);
        };
        let point = match value.as_str() {
            "after-quiescence" => Self::Quiescence,
            "after-incoming" => Self::Incoming,
            "after-marker" => Self::Marker,
            "after-rename" => Self::Rename,
            _ => {
                return Err(StoreError::Migration(format!(
                    "invalid {ACTIVATION_FAILPOINT_ENV} value {value:?}; expected one of \
                     after-quiescence, after-incoming, after-marker, after-rename"
                )));
            }
        };
        Ok(Some(point))
    }

    fn crash_if(configured: Option<Self>, point: Self) {
        if configured == Some(point) {
            eprintln!(
                "injected cluster activation crash at {point:?}; SQLite and its migration \
                 backup remain unchanged; rollback command: plurxd run"
            );
            std::process::exit(ACTIVATION_CRASH_EXIT);
        }
    }
}

/// Keeps resolved listening ports reserved across temporary import and active startup.
/// Temporary startup borrows duplicated descriptors; only confirmed drainage permits
/// handing the originals to the active node. No descriptor escapes back to the caller.
/// A fresh singleton import requires loopback sockets because its temporary
/// voter uses cleartext loopback transport. Active reopen and join retain their
/// existing configured listening-address and transport policy.
#[cfg(feature = "hiqlite-store")]
#[derive(Debug)]
pub struct StartupListeners {
    raft: std::net::TcpListener,
    api: std::net::TcpListener,
}

#[cfg(feature = "hiqlite-store")]
impl StartupListeners {
    pub fn new(
        raft: tokio::net::TcpListener,
        api: tokio::net::TcpListener,
    ) -> Result<Self, StoreError> {
        Ok(Self {
            raft: raft
                .into_std()
                .map_err(|error| StoreError::Migration(format!("owning Raft listener: {error}")))?,
            api: api.into_std().map_err(|error| {
                StoreError::Migration(format!("owning cluster API listener: {error}"))
            })?,
        })
    }

    fn validate(&self, config: &Config) -> Result<(), StoreError> {
        let actual = (self.raft.local_addr(), self.api.local_addr());
        match actual {
            (Ok(raft), Ok(api))
                if raft == config.cluster.raft_bind
                    && api == config.cluster.api_bind
                    && raft.port() != 0
                    && api.port() != 0
                    && raft != api =>
            {
                Ok(())
            }
            _ => Err(StoreError::Migration(
                "owned Raft/API listeners do not match configured nonzero listening addresses"
                    .into(),
            )),
        }
    }

    fn for_import(&self) -> Result<hiqlite::NodeListeners, StoreError> {
        let duplicate = |listener: &std::net::TcpListener| {
            listener.try_clone().map_err(|error| {
                StoreError::Migration(format!("retaining startup listener custody: {error}"))
            })
        };
        Ok(hiqlite::NodeListeners {
            raft: duplicate(&self.raft)?,
            api: duplicate(&self.api)?,
        })
    }

    fn into_vendor(self) -> hiqlite::NodeListeners {
        hiqlite::NodeListeners {
            raft: self.raft,
            api: self.api,
        }
    }
}

/// Select the daemon's one-voter replicated store before any producer or HTTP
/// listener exists.
///
/// A prior interrupted attempt consumes exactly one SQLite recovery boot: its
/// incoming target is removed, the attempt marker is fsynced away, and the
/// unchanged legacy store is returned. A completed atomic target always wins.
///
/// Each startup branch (join, reopen, first activation) is boxed. Inlined,
/// their state machines were summed into this one future, and a debug build
/// of a caller that awaits it overflowed a 2 MiB test thread's stack.
#[cfg(feature = "hiqlite-store")]
pub async fn select_daemon_store(config: &Config) -> Result<SelectedStore, StoreError> {
    select_daemon_store_observing(config, None).await
}

/// Own the authenticated clock-only transport during pending startup. The
/// callback receives the same manager later activated for normal service;
/// it must not publish general application readiness or replace its guard.
#[cfg(feature = "hiqlite-store")]
pub trait StartupClockObserver: Send + Sync {
    fn start(
        &self,
        membership: MembershipManager,
        node_id: String,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), StoreError>> + Send + '_>>;
}

#[cfg(feature = "hiqlite-store")]
async fn complete_startup_observation(
    client: &Client,
    membership: MembershipManager,
    identity: &super::ClusterIdentity,
    role: ClusterRole,
    observer: Option<&dyn StartupClockObserver>,
) -> Result<
    (
        MembershipManager,
        super::membership::StartupActivationAdmission,
    ),
    StoreError,
> {
    let observer = observer.ok_or_else(|| {
        StoreError::Database(
            "this startup consumer has no authenticated clock-observation transport; \
         pending membership cannot be activated"
                .into(),
        )
    })?;
    let installed = client
        .local_membership_admission()
        .map_err(|error| StoreError::Database(error.to_string()))?;
    let deadline = installed
        .as_any()
        .downcast_ref::<super::membership::StartupMembershipAdmission>()
        .and_then(super::membership::StartupMembershipAdmission::startup_deadline)
        .ok_or_else(|| {
            StoreError::Database("clock observation has no original startup deadline".into())
        })?;
    // Starting the observer is a local bind and task spawn. It is not tied to
    // the membership admission deadline: clock observation must never be
    // what consumes (or is refused by) that phase. The deadline itself was
    // installed after vendor startup and snapshot catch-up, so neither of
    // those spent it either.
    observer
        .start(membership.clone(), identity.node_id.clone())
        .await?;
    let guard = membership.clock_guard();
    // This node's own guard is advisory here: the daemon applies the stored
    // switch once it runs. The leader's guard is not, and the leader admits
    // the promotion, so only its answer says whether there is evidence to
    // wait for.
    startup_clock_advisory(&guard, "observation");
    // A leader that stopped after committing this node's last membership
    // change left the intent that freezes its roster row. A learner intent
    // also blocks the promotion below, so settle before asking for the vote.
    let settle_intent = || async {
        membership
            .settle_own_membership_intent(deadline)
            .await
            .map_err(|error| StoreError::Database(format!("startup membership intent: {error}")))
    };
    settle_intent().await?;
    if role == ClusterRole::Voter {
        promote_once_clock_is_measured(deadline, || {
            client.promote_after_clock_observation(deadline)
        })
        .await?;
        loop {
            if tokio::time::Instant::now() >= deadline {
                return Err(StoreError::Database(
                    "startup promotion is not applied before original deadline".into(),
                ));
            }
            let snapshot = client
                .local_db_raft_metrics()
                .map_err(|error| StoreError::Database(error.to_string()))?
                .membership_snapshot();
            if snapshot.running && snapshot.committed && snapshot.voters.contains(&identity.raft_id)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // The vote can have arrived from the leader after the first check.
        settle_intent().await?;
        // Promotion changes the roster identity; report the evidence again.
        startup_clock_advisory(&guard, "promotion");
    }
    membership
        .finish_clock_observation(deadline)
        .await
        .map_err(|error| StoreError::Database(error.to_string()))
}

/// Ask the leader for this node's vote, waiting while its clock guard has no
/// bounded measurement of the voter set and this node.
///
/// Admitting this node as a learner changed the leader's roster, which drops
/// every sample it held. An enforcing leader therefore refuses until its next
/// observation round, which this node's own first clock probe normally asks
/// for within a second or two. That refusal is made before a membership change
/// is proposed, so asking again cannot submit a second one. Every other
/// failure may have been submitted and is returned at once, never repeated.
/// The original startup deadline bounds the wait, less the reserve a late
/// admission needs to take effect, and a leader that still refuses then
/// refuses this start.
#[cfg(feature = "hiqlite-store")]
async fn promote_once_clock_is_measured<S, F>(
    deadline: tokio::time::Instant,
    mut submit: S,
) -> Result<(), StoreError>
where
    S: FnMut() -> F,
    F: std::future::Future<Output = Result<(), hiqlite::Error>>,
{
    let mut waiting = false;
    loop {
        let Err(error) = submit().await else {
            return Ok(());
        };
        let Some(cause) = super::membership::unproposed_clock_refusal(&error) else {
            return Err(StoreError::Database(format!("startup promotion: {error}")));
        };
        let retry = tokio::time::Instant::now() + CLOCK_REFUSAL_RETRY_INTERVAL;
        if retry + CLOCK_PROMOTION_RESERVE >= deadline {
            return Err(StoreError::Database(format!(
                "startup promotion: {}: the cluster leader's enforced clock guard refused this \
                 node's vote for as long as this start could wait; its last answer was: {cause}. \
                 The leader must hold a current measurement of this node and of every voter, \
                 each at most {} ms from its own clock. Check that every voter is up, that time \
                 is synchronized on all of them, the leader and this node, and that the leader \
                 can reach this node's HTTP address",
                super::clock::CLOCK_REFUSAL_CODE,
                super::clock::CLOCK_OFFSET_REFUSAL_MS
            )));
        }
        if !waiting {
            waiting = true;
            tracing::info!(
                %cause,
                "waiting for the cluster leader to measure this node's clock before promotion"
            );
        }
        tokio::time::sleep_until(retry).await;
    }
}

/// Log what the clock guard currently observes, without waiting or refusing.
/// Startup runs before the daemon applies the replicated enforcement setting,
/// so this node's guard stays advisory here; the activation admission that follows counts an
/// advisory refusal (`plurx_cluster_clock_advisory_refusals_total`) when the
/// evidence is incomplete, and the daemon applies the stored setting later.
#[cfg(feature = "hiqlite-store")]
fn startup_clock_advisory(
    guard: &super::clock::ClusterClockGuard,
    phase: &'static str,
) -> Option<super::clock::ClockRefusal> {
    match guard.check_evidence() {
        Ok(()) => {
            tracing::info!(phase, "startup clock evidence is bounded");
            None
        }
        Err(cause) => {
            tracing::warn!(
                phase,
                %cause,
                "startup clock evidence is not bounded; continuing because the clock guard \
                 is advisory during startup"
            );
            Some(cause)
        }
    }
}

#[cfg(feature = "hiqlite-store")]
pub async fn select_daemon_store_observing(
    config: &Config,
    observer: Option<&dyn StartupClockObserver>,
) -> Result<SelectedStore, StoreError> {
    select_daemon_store_inner(config, observer, None, None).await
}

/// Select through the ordinary admission path while retaining exact listener custody.
/// Fresh singleton import requires both reserved sockets to be loopback; this
/// is checked before creating or mutating the data directory. Reopen and join
/// use their ordinary listening-address and transport validation.
#[cfg(feature = "hiqlite-store")]
pub async fn select_daemon_store_observing_with_listeners(
    config: &Config,
    observer: Option<&dyn StartupClockObserver>,
    listeners: StartupListeners,
) -> Result<SelectedStore, StoreError> {
    select_daemon_store_inner(config, observer, Some(listeners), None).await
}

/// Select after daemon startup has classified the directory under its lease.
#[cfg(feature = "hiqlite-store")]
pub async fn select_daemon_store_observing_locked(
    config: &Config,
    observer: Option<&dyn StartupClockObserver>,
    lock: crate::storage::NativeDirectoryLock,
) -> Result<SelectedStore, StoreError> {
    let root = std::fs::canonicalize(&config.storage.data_dir)
        .map_err(|error| migration_io("resolving", &config.storage.data_dir, error))?;
    if root != lock.data_dir() {
        return Err(StoreError::Identity(
            "cluster startup received a different directory's lock".into(),
        ));
    }
    select_daemon_store_inner(config, observer, None, Some(lock.into_locked_file()?)).await
}

#[cfg(feature = "hiqlite-store")]
async fn select_daemon_store_inner(
    config: &Config,
    observer: Option<&dyn StartupClockObserver>,
    listeners: Option<StartupListeners>,
    daemon_lock: Option<File>,
) -> Result<SelectedStore, StoreError> {
    config.validate_cluster_runtime().map_err(|error| {
        StoreError::Migration(format!("invalid cluster configuration: {error}"))
    })?;
    const UNSUPPORTED_SINGLETON_LISTENERS: &str =
        "fresh singleton import requires owned Raft and API listeners on loopback; its temporary voter must not serve cleartext on a wildcard or non-loopback interface";
    let owned_non_loopback = listeners.is_some()
        && (!config.cluster.raft_bind.ip().is_loopback()
            || !config.cluster.api_bind.ip().is_loopback());
    if let Some(listeners) = &listeners {
        listeners.validate(config)?;
    }
    let data_dir = &config.storage.data_dir;
    let active = data_dir.join(HIQLITE_ACTIVE_DIRNAME);
    if owned_non_loopback
        && config.cluster.join_token_file.as_os_str().is_empty()
        && !path_exists(&active)?
        && !path_exists(&data_dir.join(HIQLITE_READDRESS_MARKER_FILENAME))?
    {
        return Err(StoreError::Migration(
            UNSUPPORTED_SINGLETON_LISTENERS.into(),
        ));
    }
    install_default_crypto_provider();
    std::fs::create_dir_all(&config.storage.data_dir)
        .map_err(|error| migration_io("creating", &config.storage.data_dir, error))?;
    let daemon_lock = match daemon_lock {
        Some(lock) => lock,
        None => acquire_daemon_lock(&config.storage.data_dir).await?,
    };
    if crate::storage::native::legacy_retirement_in_progress(data_dir)? {
        return Err(StoreError::Migration(
            "legacy private singleton retirement is in progress; finish a standalone startup first"
                .to_owned(),
        ));
    }
    recover_interrupted_readdress(&config.storage.data_dir)?;

    if path_exists(&active)? {
        let pending_join = !config.cluster.join_token_file.as_os_str().is_empty()
            && path_exists(&config.cluster.join_token_file)?
            && !path_exists(&active.join(ACTIVATION_MARKER_FILENAME))?;
        if pending_join {
            return Box::pin(join_fresh_store(config, daemon_lock, observer, listeners)).await;
        }
        readdress_single_voter_if_needed(config)?;
        let selected =
            Box::pin(open_active_store(config, daemon_lock, observer, listeners)).await?;
        Box::pin(finalize_pending_join_best_effort(config, &selected)).await;
        // A crash immediately after rename may expose the target before its
        // parent-directory entry is durable. Observing it on recovery lets us
        // finish that durability boundary before clearing attempt artifacts.
        sync_directory(&config.storage.data_dir)?;
        remove_abandoned_incoming(&config.storage.data_dir)?;
        remove_activation_attempt(&config.storage.data_dir)?;
        finish_readdress(&config.storage.data_dir)?;
        return Ok(selected);
    }

    // No active target, but this directory has already handed authority over.
    // Re-importing the retained source here would look like a clean first boot
    // and silently discard everything written since activation, so refuse
    // before any cleanup, attempt marker, or import can start.
    if let Some(record) = read_activated_source_record(&config.storage.data_dir)? {
        return Err(StoreError::Migration(format!(
            "{} was already activated as cluster {} but {} is missing: refusing to \
             re-import {}, which is the pre-activation rollback source and would \
             discard every change since. Restore the replicated target from a copy, \
             or delete {} to deliberately accept that rollback and its data loss. To \
             rejoin a cluster instead (for example one restored from a backup), stop the \
             node, create a new empty data directory owned by the service user, copy \
             plurx.toml and nothing else into it, move the old directory aside as a \
             retired copy and put the new one at the configured path, write a fresh join \
             token where join_token_file points, and start the node",
            config.storage.data_dir.display(),
            record.cluster_id,
            active.display(),
            config.storage.data_dir.join(SQLITE_FILENAME).display(),
            config
                .storage
                .data_dir
                .join(ACTIVATED_SOURCE_FILENAME)
                .display(),
        )));
    }

    if crate::storage::mode::has_native_selection_evidence(data_dir)? {
        return Err(StoreError::Migration(
            "this directory has native SQLite authority; finish or recover native startup before continuing"
                .to_owned(),
        ));
    }

    if !config.cluster.join_token_file.as_os_str().is_empty() {
        return Box::pin(join_fresh_store(config, daemon_lock, observer, listeners)).await;
    }

    // The preflight keeps fresh refusals side-effect free. Recheck here
    // after locked recovery has determined that this really is an import.
    if owned_non_loopback {
        return Err(StoreError::Migration(
            UNSUPPORTED_SINGLETON_LISTENERS.into(),
        ));
    }
    ensure_sqlite_source(&config.storage.data_dir)?;
    // Future-schema refusal must precede cleanup or attempt-marker writes.
    inspect_sqlite_source(&config.storage.data_dir.join(SQLITE_FILENAME))?;
    // The injection surface belongs only to a pending activation. Reading it
    // before the active-target return let a stale or misspelled environment
    // value take an already-activated server offline even though no failpoint
    // could fire on that path.
    let failpoint = ActivationFailpoint::configured()?;

    let incoming = config.storage.data_dir.join(HIQLITE_INCOMING_DIRNAME);
    let interrupted =
        path_exists(&activation_attempt_path(&config.storage.data_dir))? || path_exists(&incoming)?;
    if interrupted {
        remove_abandoned_incoming(&config.storage.data_dir)?;
        remove_activation_attempt(&config.storage.data_dir)?;
        let legacy = super::open_store(config).await?;
        let catalogue = CatalogueReader::authority(Arc::clone(&legacy.store));
        let applied = AppliedView::authority(Arc::clone(&legacy.store));
        return Ok(SelectedStore {
            store: legacy.store,
            identity: legacy.identity,
            credential_key: legacy.credential_key,
            backend: SelectedBackend::SqliteRecovery,
            membership: MembershipManager::unavailable(),
            replication: status::ReplicationMonitor::sqlite(),
            catalogue,
            applied,
            local_client: None,
            source_schema_startup_consumed: false,
            resource_custody_startup_consumed: false,
            _daemon_lock: daemon_lock,
        });
    }

    // Reuse the ordinary SQLite startup upgrade before the immutable backup is
    // published. This is the one permitted source mutation: a pre-encryption
    // Trakt row must be sealed under the node-local key before the importer can
    // audit it, and no cleartext application row may ever be submitted to Raft.
    // Opening here is still quiescent and happens after the future-schema
    // refusal above. Drop the source connection before the online backup.
    let legacy = super::open_store(config).await?;
    let identity = legacy.identity;
    let credential_key = legacy.credential_key;
    drop(legacy.store);

    match Box::pin(activate_fresh_store(
        config,
        failpoint,
        daemon_lock,
        identity,
        credential_key,
        observer,
        listeners,
    ))
    .await
    {
        Ok(store) => Ok(store),
        Err(error) => Err(activation_failure(&config.storage.data_dir, error)),
    }
}

#[cfg(feature = "hiqlite-store")]
async fn join_fresh_store(
    config: &Config,
    daemon_lock: File,
    observer: Option<&dyn StartupClockObserver>,
    listeners: Option<StartupListeners>,
) -> Result<SelectedStore, StoreError> {
    let source = config.storage.data_dir.join(SQLITE_FILENAME);
    if path_exists(&source)? {
        return Err(StoreError::Migration(format!(
            "refusing to join with existing local database {}; a cluster join consumes a fresh \
             data directory and never overwrites an installation's library",
            source.display()
        )));
    }
    let token = read_join_token_file(&config.cluster.join_token_file)?;
    let payload = decode_join_token(&token)
        .map_err(|error| StoreError::Migration(format!("{}: {}", error.code(), error)))?;
    // The coordinator owns the expiry verdict. Locally, an unused expired
    // token and an interrupted join already reserved to this node have the
    // same payload; only the replicated token record can distinguish them.
    // Rechecking the embedded timestamp here would strand an identity-bound
    // voter that failed after redemption and restarted after the token TTL.
    // The token names the protocols the cluster is using; this binary
    // implements a range. Refuse early when the two do not overlap at all —
    // but this is only the cheap local check. `preflight_voter` below is
    // authoritative, because the cluster's *active* range can have been
    // narrowed after this token was minted and only the live `cluster_meta`
    // row says so.
    //
    // Every refusal in this block runs before a single secret reaches the
    // disk. That ordering is the contract: a joiner that cannot participate
    // must leave nothing behind that a later boot could mistake for a staged
    // join, and must never hold this cluster's credentials.
    let (token_min, token_max) = payload.declared_protocol_range();
    if payload.schema_version() != AUTH_SCHEMA_VERSION
        || token_min < crate::store::AUTH_PROTOCOL_MIN
        || token_max > crate::store::AUTH_PROTOCOL_MAX
    {
        return Err(StoreError::Migration(format!(
            "join_incompatible: this join token declares schema {} and protocol {token_min}..\
             ={token_max}, but this binary implements schema {AUTH_SCHEMA_VERSION} and protocol \
             {}..={}; install a matching build on this node",
            payload.schema_version(),
            crate::store::AUTH_PROTOCOL_MIN,
            crate::store::AUTH_PROTOCOL_MAX,
        )));
    }
    let role = payload.role();
    let remote = Client::remote(
        payload
            .bootstrap()
            .iter()
            .map(|peer| peer.api_address.clone())
            .collect(),
        true,
        true,
        payload.secrets().api.clone(),
        false,
        None,
    )
    .await
    .map_err(|error| {
        StoreError::Database(format!("connecting to cluster for join preflight: {error}"))
    })?;
    HiqliteAuthStore::preflight_role(
        &remote,
        crate::store::ClusterCompatibility::CURRENT,
        role.is_learner(),
    )
    .await?;

    let existing_membership = read_local_membership(&config.storage.data_dir)?;
    let identity = match &existing_membership {
        Some(membership) => {
            if membership.cluster_id != payload.cluster_id()
                || membership.raft_id != payload.raft_id()
            {
                return Err(StoreError::Identity(
                    "join token does not match the interrupted local membership".to_owned(),
                ));
            }
            if membership.role != role {
                return Err(StoreError::Identity(format!(
                    "join token admits this node as a {} but the interrupted local join is a {}; \
                     a role is not something a retry may change",
                    role.as_str(),
                    membership.role.as_str()
                )));
            }
            super::ClusterIdentity {
                cluster_id: membership.cluster_id.clone(),
                node_id: membership.node_id.clone(),
                raft_id: membership.raft_id,
            }
        }
        None => super::initialize_join_identity(
            &config.storage.data_dir,
            payload.cluster_id(),
            payload.raft_id(),
        )?,
    };
    let local = configured_local_peer(config, payload.raft_id())?;
    let token_digest = join_token_digest(&token);
    let membership = LocalMembership {
        version: local_membership_version(role),
        cluster_id: payload.cluster_id().to_owned(),
        node_id: identity.node_id.clone(),
        raft_id: payload.raft_id(),
        local: local.clone(),
        bootstrap: payload.bootstrap().to_vec(),
        join_token_digest: Some(token_digest.clone()),
        role,
    };
    redeem_remote_join(
        &payload,
        RedeemJoinRequest {
            token_digest,
            raft_id: payload.raft_id(),
            node_id: identity.node_id.clone(),
            hostname: super::membership::system_short_hostname().unwrap_or_default(),
            raft_address: local.raft_address.clone(),
            api_address: local.api_address.clone(),
            http_base: configured_artwork_url(config)?,
            schema_version: AUTH_SCHEMA_VERSION,
            protocol_version: crate::store::AUTH_PROTOCOL_VERSION,
            protocol_min: crate::store::AUTH_PROTOCOL_MIN,
            protocol_max: crate::store::AUTH_PROTOCOL_MAX,
            sharing: super::membership::SharingJoinCapabilities::for_current_binary(),
            live_tv_v1: true,
        },
    )
    .await?;

    persist_join_secret(
        &config.storage.data_dir.join(RAFT_SECRET_FILENAME),
        &payload.secrets().raft,
    )?;
    persist_join_secret(
        &config.storage.data_dir.join(API_SECRET_FILENAME),
        &payload.secrets().api,
    )?;
    persist_join_secret(
        &config.cluster.credential_key_path(&config.storage.data_dir),
        &payload.secrets().credential_key,
    )?;
    let secrets = read_existing_secrets(&config.storage.data_dir)?;
    // A verified activation marker, not the directory name, is the commit bit.
    // The joiner starts at its final path; failed post-Client startup now
    // retains the directory lock through real listener/storage drainage.
    // A crash before the marker leaves
    // the token and node id in place; the next boot re-enters this path, redeems
    // idempotently for the same node, and resumes the partial voter.
    let active = config.storage.data_dir.join(HIQLITE_ACTIVE_DIRNAME);
    std::fs::create_dir_all(&active).map_err(|error| migration_io("creating", &active, error))?;
    sync_directory(&config.storage.data_dir)?;
    let cleanup_lock = daemon_lock
        .try_clone()
        .map_err(|error| migration_io("retaining daemon lock", &config.storage.data_dir, error))?;
    let (client, _, mut pending_client) = start_voter(
        config,
        &active,
        &secrets,
        &identity,
        Some(&membership),
        true,
        Some(cleanup_lock),
        false,
        true,
        listeners.map(StartupListeners::into_vendor),
    )
    .await?;
    // Every handled error below awaits the voter's drain before returning.
    let result: Result<SelectedStore, StoreError> = async {
        let store = open_joined_store(client.clone(), &active.join("telemetry.db")).await?;
        verify_store_identity(&store, payload.cluster_id()).await?;
        let mut activation_marker = payload.activation_marker().clone();
        activation_marker.admitted_role = Some(role);

        // Keep the caught-up voter alive. No stop/rebind boundary is needed because
        // every durable file already lives at the final path. Pending ownership
        // remains armed until the final publication/finalization awaits complete.
        let credential_key = open_active_credential_key(config, &store, &identity).await?;
        let concrete_store = Arc::new(store);
        let store: Arc<dyn Store> = concrete_store.clone();
        // Membership writes `settings` through its own client; it raises the
        // same floor as the store (E1b, read-your-write).
        let settings_floor = concrete_store.settings_write_floor();
        let replication = status::ReplicationMonitor::replicated(
            client.clone(),
            active.clone(),
            HIQLITE_DATABASE_FILENAME,
        );
        let applied = AppliedView::replicated(
            Arc::clone(&store),
            Arc::clone(&concrete_store),
            replication.metrics_handle(),
            &client,
        );
        let catalogue = CatalogueReader::replicated(
            Arc::clone(&store),
            concrete_store.clone(),
            replication.metrics_handle(),
            config.cluster.bounded_replica_reads,
            config.cluster.bounded_replica_max_lag_entries,
        );
        let membership_manager = MembershipManager::clock_observation(
            client.clone(),
            replication.clone(),
            Arc::clone(&store),
            settings_floor,
            identity.clone(),
            local,
            configured_join_url(config)?,
            configured_http_origins(config)?,
            JoinSecrets {
                raft: secrets.raft,
                api: secrets.api,
                credential_key: read_secret(
                    &config.cluster.credential_key_path(&config.storage.data_dir),
                )?,
            },
            load_or_create_activity_signing_key(&config.storage.data_dir)?,
            activation_marker.clone(),
            role,
            config.storage.data_dir.clone(),
        )
        .await
        .map_err(|error| StoreError::Database(error.to_string()))?;
        let (membership_manager, activation_admission) =
            complete_startup_observation(&client, membership_manager, &identity, role, observer)
                .await?;
        if role == ClusterRole::Voter {
            let admit_next = || {
                activation_admission
                    .revalidate()
                    .map_err(|error| StoreError::Database(error.to_string()))
            };
            concrete_store
                .install_adaptive_playback_authority(Some(&admit_next))
                .await?;
        }
        activation_admission
            .revalidate()
            .map_err(|error| StoreError::Database(error.to_string()))?;
        publish_join_activation(
            &config.storage.data_dir,
            &active,
            &activation_marker,
            &membership,
            JoinActivationFailpoint::None,
        )?;
        ensure_activated_source_record(&config.storage.data_dir, &activation_marker)?;
        if role == ClusterRole::Voter {
            activation_admission
                .revalidate()
                .map_err(|error| StoreError::Database(error.to_string()))?;
            client
                .finish_clock_observation()
                .map_err(|error| StoreError::Database(error.to_string()))?;
        }
        let selected = SelectedStore {
            store,
            identity,
            credential_key,
            backend: SelectedBackend::Replicated,
            membership: membership_manager,
            replication,
            catalogue,
            applied,
            local_client: Some(client),
            source_schema_startup_consumed: false,
            resource_custody_startup_consumed: false,
            _daemon_lock: daemon_lock,
        };
        finalize_pending_join_best_effort(config, &selected).await;
        Ok(selected)
    }
    .await;
    if let Some(pending) = pending_client.as_mut() {
        if result.is_ok() {
            pending.handoff();
        } else {
            pending.drain_now().await;
        }
    }
    result
}

/// Finish opening an admitted voter across the brief no-quorum window that
/// adding the second vote can create.
///
/// `start_voter` has already proved committed membership and target-local
/// catch-up. On a two-voter cluster, however, the coordinator and joiner must
/// both be scheduled for the authority read in `HiqliteAuthStore::open` to
/// succeed. A loaded shared runner can pause the coordinator past the store's
/// ordinary five-second read-recovery budget. Keep the process and its caught-
/// up Raft state alive, retry only that explicit quorum error, and retain the
/// existing sixteen-second leader-recovery ceiling. Every compatibility,
/// identity, schema, transport, and timeout failure remains terminal.
#[cfg(feature = "hiqlite-store")]
async fn open_joined_store(
    client: Client,
    telemetry_path: &Path,
) -> Result<HiqliteAuthStore, StoreError> {
    let deadline = tokio::time::Instant::now() + REPLICATED_LEADER_RECOVERY_BUDGET;
    let mut attempt = 0_u32;
    loop {
        attempt += 1;
        let opened = tokio::time::timeout_at(
            deadline,
            HiqliteAuthStore::open(client.clone(), telemetry_path),
        )
        .await;
        match opened {
            Ok(Ok(store)) => return Ok(store),
            Ok(Err(error)) if join_store_open_quorum_unavailable(&error) => {
                if tokio::time::Instant::now() >= deadline {
                    return Err(error);
                }
                tracing::warn!(
                    attempt,
                    budget_seconds = REPLICATED_LEADER_RECOVERY_BUDGET.as_secs(),
                    %error,
                    "joined voter lost startup quorum while opening the replicated store; retrying"
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Ok(Err(error)) => return Err(error),
            Err(_) => {
                return Err(StoreError::Database(format!(
                    "joined voter did not regain startup quorum within {:?}",
                    REPLICATED_LEADER_RECOVERY_BUDGET
                )));
            }
        }
    }
}

#[cfg(feature = "hiqlite-store")]
fn join_store_open_quorum_unavailable(error: &StoreError) -> bool {
    matches!(
        error,
        StoreError::Database(message)
            if message.starts_with("CheckIsLeaderError:")
                && message.contains("not enough for a quorum")
    )
}

/// Publish a joined node's local role before making its active store
/// authoritative.
///
/// The ordering is the safety property. A retry after the failpoint sees the
/// role record and no activation marker, re-enters the idempotent join path,
/// and can never default a learner to voter. The private failpoint is used by
/// the crash-restart regression below; it is not configurable in production.
#[cfg(feature = "hiqlite-store")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JoinActivationFailpoint {
    None,
    #[cfg(test)]
    AfterMembership,
}

#[cfg(feature = "hiqlite-store")]
fn publish_join_activation(
    data_dir: &Path,
    active: &Path,
    marker: &ActivationMarker,
    membership: &LocalMembership,
    failpoint: JoinActivationFailpoint,
) -> Result<(), StoreError> {
    write_local_membership(data_dir, membership)?;
    sync_directory(data_dir)?;
    #[cfg(test)]
    if failpoint == JoinActivationFailpoint::AfterMembership {
        return Err(StoreError::Migration(
            "join activation failpoint after durable membership".to_owned(),
        ));
    }
    #[cfg(not(test))]
    let _ = failpoint;
    write_activation_marker(active, marker)?;
    sync_directory(active)?;
    sync_directory(data_dir)
}

#[cfg(feature = "hiqlite-store")]
async fn finalize_pending_join_best_effort(config: &Config, selected: &SelectedStore) {
    if let Err(error) = finalize_pending_join(config, selected).await {
        #[cfg(feature = "fixtures")]
        {
            // Closed error class/API code only: never log the identity-bound
            // token, request body, credential, or unbounded remote message.
            let (class, message) = match &error {
                StoreError::Database(message) => ("database", Some(message.as_str())),
                StoreError::Migration(message) => ("migration", Some(message.as_str())),
                StoreError::JoinRefused(message) => ("join_refused", Some(message.as_str())),
                StoreError::Task(_) => ("task", None),
                StoreError::Identity(_) => ("identity", None),
                _ => ("other", None),
            };
            let code = message
                .and_then(|message| message.split(':').next())
                .filter(|code| {
                    !code.is_empty()
                        && code.len() <= 64
                        && code
                            .bytes()
                            .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
                })
                .unwrap_or("no_closed_api_code");
            let detail = match message {
                Some(message)
                    if message.contains("joining node has not committed voter membership") =>
                {
                    "voter_membership_not_committed"
                }
                Some(message)
                    if message.contains("joining node has not committed learner membership") =>
                {
                    "learner_membership_not_committed"
                }
                Some(message)
                    if message.contains(
                        "installed sharing schema requires a compatible admitted member",
                    ) =>
                {
                    "installed_sharing_admitted_capability_missing"
                }
                Some(message) if message.contains("sharing membership admission is in flight") => {
                    "sharing_membership_intent_in_flight"
                }
                Some(message) if message.contains("no such table") => "sqlite_table_absent",
                Some(message) if message.contains("no such column") => "sqlite_column_absent",
                Some(message) if message.contains("constraint failed") => {
                    "sqlite_constraint_failed"
                }
                Some(message) if message.contains("trigger") => "sqlite_trigger_failure",
                Some(message) if message.contains("leader") => "leader_changed_or_unavailable",
                _ => "unclassified",
            };
            eprintln!(
                "Actual joined startup token finalization pending: class={class} code={code} detail={detail}"
            );
        }

        // The voter and activation marker are already durable at this point.
        // Finalization only consumes the coordinator's one-time record, so a
        // temporarily unavailable coordinator must not take this voter back
        // offline. The identity-bound token file remains for the next boot.
        tracing::warn!(
            error = %error,
            "joined voter is healthy but token finalization is pending; startup will retry"
        );
    }
}

#[cfg(feature = "hiqlite-store")]
async fn finalize_pending_join(
    config: &Config,
    selected: &SelectedStore,
) -> Result<(), StoreError> {
    let path = &config.cluster.join_token_file;
    if path.as_os_str().is_empty() || !path_exists(path)? {
        return Ok(());
    }
    let Some(membership) = read_local_membership(&config.storage.data_dir)? else {
        tracing::warn!("join-token file is present but this node has no staged join; ignoring it");
        return Ok(());
    };
    let Some(expected_digest) = membership.join_token_digest.as_deref() else {
        tracing::warn!(
            "join-token file is present on an initial voter that was never admitted; ignoring it"
        );
        return Ok(());
    };
    let token = read_join_token_file(path)?;
    let token_digest = join_token_digest(&token);
    if token_digest != expected_digest {
        tracing::warn!("join-token file does not match this node's staged join; ignoring it");
        return Ok(());
    }
    let payload = decode_join_token(&token)
        .map_err(|error| StoreError::Migration(format!("{}: {}", error.code(), error)))?;
    if payload.cluster_id() != membership.cluster_id
        || payload.raft_id() != membership.raft_id
        || payload.role() != membership.role
    {
        return Err(StoreError::Identity(
            "staged join token does not match local membership identity".to_owned(),
        ));
    }
    // Installed Sharing finalization requires capabilities from this exact
    // admitted member's current heartbeat. Selection precedes the ordinary
    // Source schema phase, so qualify the retained real master here before
    // consuming the token; token-bound join declarations are not a substitute
    // for the current member's verified purpose material.
    selected
        .membership
        .prepare_purpose_master(Arc::clone(&selected.credential_key))
        .await
        .map_err(|error| StoreError::Migration(format!("{}: {}", error.code(), error)))?;
    let request = FinalizeJoinRequest {
        token_digest,
        raft_id: membership.raft_id,
        node_id: selected.identity.node_id.clone(),
    };
    finalize_once_clock_is_measured(|| finalize_remote_join(&payload, request.clone())).await?;
    std::fs::remove_file(path)
        .map_err(|error| migration_io("removing redeemed token", path, error))?;
    if let Some(parent) = path.parent() {
        sync_directory(parent)?;
    }
    Ok(())
}

/// Finalize the join token, waiting while the coordinator's clock guard
/// re-measures the voter set that this node's promotion just changed.
///
/// The clock refusal comes before the token is touched, and finalizing twice
/// is idempotent. Any other failure is returned at once; the caller keeps the
/// token file and the next start tries again.
#[cfg(feature = "hiqlite-store")]
async fn finalize_once_clock_is_measured<S, F>(mut submit: S) -> Result<(), StoreError>
where
    S: FnMut() -> F,
    F: std::future::Future<Output = Result<(), StoreError>>,
{
    let until = tokio::time::Instant::now() + CLOCK_JOIN_FINALIZE_WAIT;
    loop {
        let outcome = submit().await;
        let refused_for_clock = matches!(
            &outcome,
            Err(StoreError::Migration(message))
                if message.split(':').next() == Some(super::clock::CLOCK_REFUSAL_CODE)
        );
        let retry = tokio::time::Instant::now() + CLOCK_REFUSAL_RETRY_INTERVAL;
        if !refused_for_clock || retry >= until {
            return outcome;
        }
        tokio::time::sleep_until(retry).await;
    }
}

#[cfg(feature = "hiqlite-store")]
fn read_join_token_file(path: &Path) -> Result<String, StoreError> {
    let raw = std::fs::read_to_string(path)
        .map_err(|error| migration_io("reading join token", path, error))?;
    let token = raw.trim();
    if token.is_empty() || token.lines().count() != 1 {
        return Err(StoreError::Migration(
            "join_token_invalid: join-token file must contain exactly one token".to_owned(),
        ));
    }
    Ok(token.to_owned())
}

#[cfg(feature = "hiqlite-store")]
fn persist_join_secret(path: &Path, secret: &str) -> Result<(), StoreError> {
    if secret.len() != 64 || !secret.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(StoreError::Migration(
            "join_token_invalid: encrypted cluster secret is malformed".to_owned(),
        ));
    }
    if path_exists(path)? {
        if read_secret(path)? != secret {
            return Err(StoreError::Identity(
                "join token secrets do not match the interrupted local join".to_owned(),
            ));
        }
        return Ok(());
    }
    let parent = path.parent().ok_or_else(|| {
        StoreError::Migration("join secret path has no parent directory".to_owned())
    })?;
    std::fs::create_dir_all(parent).map_err(|error| migration_io("creating", parent, error))?;
    write_private_file(path, format!("{secret}\n").as_bytes())?;
    sync_directory(parent)
}

#[cfg(feature = "hiqlite-store")]
async fn redeem_remote_join(
    payload: &JoinToken,
    request: RedeemJoinRequest,
) -> Result<(), StoreError> {
    let path = match payload.role() {
        ClusterRole::Voter => "/api/v1/cluster/join/redeem",
        ClusterRole::Learner => "/api/v1/cluster/learner/join/redeem",
    };
    post_join_request(payload, path, &request).await
}

#[cfg(feature = "hiqlite-store")]
async fn finalize_remote_join(
    payload: &JoinToken,
    request: FinalizeJoinRequest,
) -> Result<(), StoreError> {
    let path = match payload.role() {
        ClusterRole::Voter => "/api/v1/cluster/join/finalize",
        ClusterRole::Learner => "/api/v1/cluster/learner/join/finalize",
    };
    post_join_request(payload, path, &request).await
}

#[cfg(feature = "hiqlite-store")]
async fn post_join_request<T: Serialize>(
    payload: &JoinToken,
    path: &str,
    request: &T,
) -> Result<(), StoreError> {
    post_join_url(
        &join_client()?,
        format!("{}{path}", payload.bootstrap_http()),
        request,
    )
    .await
}

#[cfg(feature = "hiqlite-store")]
fn join_client() -> Result<reqwest::Client, StoreError> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .connect_timeout(JOIN_CONNECT_TIMEOUT)
                .timeout(JOIN_TOTAL_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .cloned()
        .map_err(|error| {
            StoreError::Database(format!("building bounded join coordinator client: {error}"))
        })
}

#[cfg(feature = "hiqlite-store")]
async fn post_join_url<T: Serialize>(
    client: &reqwest::Client,
    url: String,
    request: &T,
) -> Result<(), StoreError> {
    let response = client
        .post(url)
        .json(request)
        .send()
        .await
        .map_err(join_request_error)?;
    if response.status().is_success() {
        return Ok(());
    }
    let status = response.status();
    let error = bounded_join_error_response(response)
        .await?
        .and_then(|body| serde_json::from_slice::<JoinApiError>(&body).ok())
        .unwrap_or(JoinApiError {
            code: "membership_internal".to_owned(),
            message: "join coordinator refused the request".to_owned(),
        });
    Err(StoreError::Migration(format!(
        "{}: {} (HTTP {status})",
        error.code, error.message
    )))
}

#[cfg(feature = "hiqlite-store")]
fn join_request_error(error: reqwest::Error) -> StoreError {
    if error.is_timeout() {
        StoreError::Migration(
            "join_request_ambiguous: the coordinator did not answer within 30 s; the request \
             may have been accepted — re-run the same staged join, do not mint a new token"
                .to_owned(),
        )
    } else {
        StoreError::Database(format!("contacting join coordinator: {error}"))
    }
}

#[cfg(feature = "hiqlite-store")]
async fn bounded_join_error_response(
    response: reqwest::Response,
) -> Result<Option<Vec<u8>>, StoreError> {
    if response
        .content_length()
        .is_some_and(|length| length > JOIN_ERROR_MAX_BYTES)
    {
        return Err(StoreError::Migration(format!(
            "join_response_too_large: the coordinator error exceeded {JOIN_ERROR_MAX_BYTES} bytes"
        )));
    }
    let mut body = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(join_request_error)?;
        if bytes.len().saturating_add(chunk.len()) > JOIN_ERROR_MAX_BYTES as usize {
            return Err(StoreError::Migration(format!(
                "join_response_too_large: the coordinator error exceeded {JOIN_ERROR_MAX_BYTES} bytes"
            )));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok((!bytes.is_empty()).then_some(bytes))
}

#[cfg(feature = "hiqlite-store")]
#[derive(Deserialize)]
struct JoinApiError {
    code: String,
    message: String,
}

/// Connect a maintenance command to an already-running activated voter.
///
/// This path never imports and never starts a second local voter. It is safe
/// beside `plurxd run`; an unmigrated directory is refused before creating any
/// replicated state.
#[cfg(feature = "hiqlite-store")]
pub async fn connect_activated_store(config: &Config) -> Result<Arc<dyn Store>, StoreError> {
    install_default_crypto_provider();
    let active = config.storage.data_dir.join(HIQLITE_ACTIVE_DIRNAME);
    if !path_exists(&active)? {
        return Err(StoreError::Migration(format!(
            "{} is not activated; only `plurxd run` may import SQLite into Hiqlite",
            config.storage.data_dir.display()
        )));
    }
    let marker = read_activation_marker(&active)?;
    let identity = super::initialize_identity(&config.storage.data_dir, &marker.cluster_id)?;
    let secret_api = read_secret(&config.storage.data_dir.join(API_SECRET_FILENAME))?;
    let address = local_voter_api_address(config, &identity)?;
    let client = Client::remote(vec![address], true, true, secret_api, false, None)
        .await
        .map_err(|error| {
            StoreError::Database(format!(
                "connecting to the running local Hiqlite voter: {error}"
            ))
        })?;
    let store = HiqliteAuthStore::open(client, &active.join("telemetry.db")).await?;
    verify_store_identity(&store, &marker.cluster_id).await?;
    Ok(Arc::new(store))
}

#[cfg(feature = "hiqlite-store")]
fn local_voter_api_address(
    config: &Config,
    identity: &super::ClusterIdentity,
) -> Result<String, StoreError> {
    match read_local_membership(&config.storage.data_dir)? {
        Some(membership)
            if membership.cluster_id == identity.cluster_id
                && membership.node_id == identity.node_id =>
        {
            Ok(membership.local.api_address)
        }
        Some(_) => Err(StoreError::Identity(
            "membership.json does not match activation.json and node.id".to_owned(),
        )),
        None => Ok(local_client_address(config.cluster.api_bind).to_string()),
    }
}

#[cfg(feature = "hiqlite-store")]
async fn activate_fresh_store(
    config: &Config,
    failpoint: Option<ActivationFailpoint>,
    daemon_lock: File,
    identity: super::ClusterIdentity,
    credential_key: Arc<CredentialKey>,
    observer: Option<&dyn StartupClockObserver>,
    listeners: Option<StartupListeners>,
) -> Result<SelectedStore, StoreError> {
    write_activation_attempt(&config.storage.data_dir)?;
    ActivationFailpoint::crash_if(failpoint, ActivationFailpoint::Quiescence);

    let prepared = prepare_sqlite_import(&config.storage.data_dir)?;
    if identity.cluster_id != prepared.cluster_id {
        return Err(StoreError::Identity(format!(
            "SQLite instance.id changed while preparing activation: opened {}, backup contains {}",
            identity.cluster_id, prepared.cluster_id
        )));
    }
    verify_legacy_ownership(&prepared.backup_path, &identity)?;
    let secrets = load_or_create_secrets(&config.storage.data_dir)?;
    let incoming = config.storage.data_dir.join(HIQLITE_INCOMING_DIRNAME);
    std::fs::create_dir(&incoming).map_err(|error| migration_io("creating", &incoming, error))?;
    if let Err(error) = sync_directory(&config.storage.data_dir) {
        return Err(cleanup_incoming_failure(&incoming, error));
    }

    // The temporary import voter always stays on loopback. This preserves the
    // pre-M3 activation failpoints and lets cleartext staging shut down cleanly.
    // Once the atomic active target exists, the closed-store readdress path
    // below rebuilds sole-voter metadata with an explicitly advertised address.
    let import_listeners = listeners
        .as_ref()
        .map(StartupListeners::for_import)
        .transpose()?;
    let import_lock = Some(daemon_lock.try_clone().map_err(|error| {
        migration_io(
            "retaining import daemon lock",
            &config.storage.data_dir,
            error,
        )
    })?);
    let (client, mut pending_import) = match start_voter(
        config,
        &incoming,
        &secrets,
        &identity,
        None,
        false,
        import_lock,
        true,
        false,
        import_listeners,
    )
    .await
    {
        Ok((client, _, pending)) => (client, pending),
        // Startup may still be draining under its retained root lease.
        // Recovery cleans the incoming target only after that fence releases.
        Err(error) => return Err(error),
    };
    let store = match HiqliteAuthStore::bootstrap(
        client.clone(),
        &prepared.cluster_id,
        &incoming.join("telemetry.db"),
    )
    .await
    {
        Ok(store) => store,
        Err(error) => return abort_incoming(client, &incoming, error, false, pending_import).await,
    };
    ActivationFailpoint::crash_if(failpoint, ActivationFailpoint::Incoming);

    let report = match store
        .import_sqlite_backup(
            &prepared.backup_path,
            &prepared.backup_sha256,
            prepared.schema_version,
        )
        .await
    {
        Ok(report) => report,
        Err(error) => {
            drop(store);
            return abort_incoming(client, &incoming, error, false, pending_import).await;
        }
    };
    let marker = ActivationMarker::from_report(&prepared.cluster_id, report);
    if let Err(error) = write_activation_marker(&incoming, &marker) {
        drop(store);
        return abort_incoming(client, &incoming, error, false, pending_import).await;
    }
    ActivationFailpoint::crash_if(failpoint, ActivationFailpoint::Marker);

    drop(store);
    if let Err(error) = shutdown_voter(&client, false).await {
        drop(client);
        let error = StoreError::Database(format!("stopping incoming Hiqlite voter: {error}"));
        return Err(if pending_import.is_some() {
            error
        } else {
            cleanup_incoming_failure(&incoming, error)
        });
    }
    if let Some(pending) = pending_import.as_mut() {
        pending.handoff();
    }
    drop(client);
    if let Err(error) = sync_directory(&incoming) {
        return Err(cleanup_incoming_failure(&incoming, error));
    }

    let active = config.storage.data_dir.join(HIQLITE_ACTIVE_DIRNAME);
    if let Err(error) = std::fs::rename(&incoming, &active) {
        return Err(cleanup_incoming_failure(
            &incoming,
            migration_io("activating", &active, error),
        ));
    }
    ActivationFailpoint::crash_if(failpoint, ActivationFailpoint::Rename);
    sync_directory(&config.storage.data_dir)?;
    remove_activation_attempt(&config.storage.data_dir)?;

    readdress_single_voter_if_needed(config)?;
    let selected = open_active_store_with_key(
        config,
        daemon_lock,
        Some(credential_key),
        observer,
        listeners,
    )
    .await?;
    finish_readdress(&config.storage.data_dir)?;
    Ok(selected)
}

impl ActivationMarker {
    #[cfg(feature = "hiqlite-store")]
    fn from_report(cluster_id: &str, report: SqliteImportReport) -> Self {
        Self {
            marker_version: ACTIVATION_MARKER_VERSION,
            cluster_id: cluster_id.to_owned(),
            source_backup_sha256: report.backup_sha256,
            source_schema_version: report.source_schema_version,
            replicated_schema_version: AUTH_SCHEMA_BASELINE_VERSION,
            imported_rows: report.imported_rows,
            table_hashes: report.tables,
            admitted_role: None,
        }
    }

    pub(crate) fn validate(&self) -> Result<(), StoreError> {
        if self.marker_version == 0 || self.marker_version > ACTIVATION_MARKER_VERSION {
            return Err(StoreError::Migration(format!(
                "unsupported Hiqlite activation marker version {}",
                self.marker_version
            )));
        }
        if self.cluster_id.trim().is_empty()
            || self.source_schema_version <= 0
            || !(AUTH_SCHEMA_MIGRATION_SOURCE..=AUTH_SCHEMA_VERSION)
                .contains(&self.replicated_schema_version)
            || !is_sha256(&self.source_backup_sha256)
            || self.table_hashes.is_empty()
        {
            return Err(StoreError::Migration(
                "Hiqlite activation marker is incomplete".to_owned(),
            ));
        }
        let mut names = BTreeSet::new();
        for table in &self.table_hashes {
            if table.table.is_empty()
                || !names.insert(table.table.as_str())
                || !is_sha256(&table.sha256)
            {
                return Err(StoreError::Migration(
                    "Hiqlite activation marker has invalid table hashes".to_owned(),
                ));
            }
        }
        Ok(())
    }
}

/// Install the process-level rustls provider every TLS path here depends on.
///
/// `rustls` panics rather than erroring when a process reaches TLS with no
/// default provider and more than one provider feature compiled. `plurxd run`
/// used to be covered only by accident: `hiqlite::start_node` installs one on the
/// server side, which the maintenance commands never call, so `reset-password`
/// and `refresh-metadata` aborted on every activated node. Installing here rather
/// than in one binary's entry point keeps a future caller from reintroducing that
/// gap.
///
/// Since K-08 §3.6 option A the workspace graph compiles `ring` as the only
/// rustls provider (`vendor/hiqlite` no longer asks for `aws-lc-rs` through
/// `axum-server/tls-rustls`, `rustls/prefer-post-quantum` or `tokio-rustls`'s
/// default features), so rustls would now select `ring` on its own. The explicit
/// install stays: it names the choice where a reader looks for it, and
/// `tests/rustls_single_provider.rs` is what fails if a second provider returns.
///
/// Idempotent: a losing race or an already-installed provider returns `Err`,
/// which is the same end state as winning.
#[cfg(feature = "hiqlite-store")]
fn install_default_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Rebuild a sole voter's local Raft metadata around its unchanged state
/// machine, for the two cases that need it before Hiqlite opens the target.
///
/// **Address change.** Openraft supports an atomic `SetNodes` address update,
/// but Hiqlite 0.14 does not expose it. Rebuilding only the one-voter Raft
/// metadata from Hiqlite's metadata-reset backup is safe while there is exactly
/// one voter; doing the same after a peer exists would fork membership history
/// and is refused.
///
/// **Ungraceful shutdown.** Hiqlite's `auto-heal` deletes the whole
/// state-machine database whenever it finds its own lock file at startup, and
/// expects the Raft log to rebuild it. Activation imports the operator's SQLite
/// data straight into that database rather than through Raft, and nothing
/// snapshots before `logs_until_snapshot`, so for an activated node that
/// replay reconstructs nothing and the install is lost. Running first, while
/// the database is still intact, turns that into an ordinary crash recovery:
/// the committed state machine is preserved and only the one-voter Raft
/// metadata is rebuilt around it. A sole voter acks a write only after applying
/// it, so the discarded log tail holds nothing a client was told was durable.
/// A node with peers is left to Hiqlite, whose catch-up from the leader is the
/// correct recovery there and does not fork membership.
///
/// **Condemned state machine.** Hiqlite marks a database it found damaged, or
/// left with half of an entry applied, beside its lock file. Preserving that
/// image would keep the damage and discard the snapshot and log that repair
/// it, so with an intact local snapshot recovery is left to Hiqlite here too.
/// Without one, the image is the only copy of the activated data and is preserved.
///
/// **Missing state machine.** If the database is already gone (auto-heal
/// deleted it and a crash landed before the rebuild wrote it back), there is
/// nothing to preserve and the peer count is unknown. With the address
/// unchanged and a local snapshot present, recovery is left to Hiqlite's
/// start-up restore; with no snapshot, or with an address change, startup
/// refuses and says why.
#[cfg(feature = "hiqlite-store")]
fn readdress_single_voter_if_needed(config: &Config) -> Result<(), StoreError> {
    let active = config.storage.data_dir.join(HIQLITE_ACTIVE_DIRNAME);
    let ungraceful_shutdown = path_exists(&active.join("state_machine").join("lock"))?;
    let advertised = !config.cluster.advertise_host.trim().is_empty();
    if !advertised && !ungraceful_shutdown {
        return Ok(());
    }
    let existing_membership = read_local_membership(&config.storage.data_dir)?;
    // This rebuilds one-voter Raft metadata around a preserved state machine.
    // A learner is never a sole voter — it was admitted into an existing
    // cluster and its recovery is catching up from the leader, exactly as for
    // any node with peers. The peer count below reaches the same conclusion,
    // but only after opening the closed state machine; say it here instead.
    if existing_membership
        .as_ref()
        .is_some_and(|membership| membership.role.is_learner())
    {
        return Ok(());
    }
    // Settle on whether the committed address already matches configuration,
    // not on whether it looks like loopback. A loopback-literal advertise_host
    // is a legitimate configuration - two daemons on one host, and the whole
    // cluster harness - and testing loopback-ness there never reaches a fixed
    // point, so every boot would rebuild the state machine and every joined
    // follower would refuse to start.
    let address_changed = match &existing_membership {
        Some(membership) if advertised => {
            membership.local != configured_local_peer(config, membership.raft_id)?
        }
        Some(_) => false,
        None => advertised,
    };
    if !address_changed && !ungraceful_shutdown {
        return Ok(());
    }

    if ungraceful_shutdown && path_exists(&active.join("state_machine").join("lock.rebuild"))? {
        if has_intact_state_machine_snapshot(&active)? {
            if address_changed {
                return Err(StoreError::Migration(
                    "cluster.advertise_host changed, but this node's database is damaged or \
                     half-applied and must be rebuilt first; start once with the previous \
                     advertise_host (or without one, if none was set), then change the address"
                        .to_owned(),
                ));
            }
            tracing::warn!(
                "this node's database is damaged or half-applied; Hiqlite rebuilds it from the \
                 latest local snapshot and the local Raft log, and catches up from the leader if \
                 this node has peers"
            );
            return Ok(());
        }
        tracing::error!(
            "this node's database is damaged or half-applied and there is no intact local \
             snapshot to rebuild it from; a sole voter keeps it as it is, because it is the only copy. \
             Restore this node from a backup"
        );
    }

    let marker = read_activation_marker(&active)?;
    let mut identity = super::initialize_identity(&config.storage.data_dir, &marker.cluster_id)?;
    if let Some(membership) = &existing_membership {
        if membership.cluster_id != marker.cluster_id || membership.node_id != identity.node_id {
            return Err(StoreError::Identity(
                "membership.json does not match activation.json and node.id".to_owned(),
            ));
        }
        identity.raft_id = membership.raft_id;
    }
    // Decide sole-voter-ness from replicated cluster_nodes rows in the closed
    // state machine, not from membership.json. redeem() writes an admitted peer
    // there before it answers the joining node, whereas membership.json records
    // the bootstrap list once and is never refreshed, so a coordinator that has
    // since admitted a peer still reads as a lone voter and would rebuild
    // one-node Raft metadata that silently ejects it.
    //
    // A missing state machine says nothing about peers, and leaves nothing for
    // this rebuild to preserve. Hiqlite's auto-heal deletes the database when
    // it finds its own lock and a crash can land before the rebuild writes it
    // back, so the next boot finds the lock and no database. Reading that as
    // "no admitted peers" sent a voter of a live cluster down the sole-voter
    // snapshot below, which cannot open the missing file and failed every boot.
    // Hiqlite's own recovery for an absent database restores the latest local
    // snapshot and catches up from the cluster; that is the only recovery
    // there is, for a sole voter as much as for a voter with peers.
    let Some(admitted_peers) = admitted_peer_count(&active, identity.raft_id)? else {
        let database = active
            .join("state_machine")
            .join("db")
            .join(HIQLITE_DATABASE_FILENAME);
        if address_changed {
            return Err(StoreError::Migration(match existing_membership {
                Some(_) => format!(
                    "cluster.advertise_host changed, but the state machine database {} is \
                     missing, so there is no committed membership to carry to the new address; \
                     start once with the previous advertise_host so the node restores its state \
                     machine, then change the address",
                    database.display()
                ),
                None => format!(
                    "cluster.advertise_host is set on a node with no recorded membership, and \
                     the state machine database {} is missing, so there is nothing to advertise; \
                     start once without advertise_host so the node restores its state machine, \
                     then set it",
                    database.display()
                ),
            }));
        }
        // Activation imports the operator's data straight into the state
        // machine rather than through Raft, so replaying the log rebuilds none
        // of it, and a node whose own log is intact is never sent a snapshot by
        // a leader. Without a local snapshot to restore, Hiqlite would open an
        // empty database; refuse here, where the cause can still be named.
        if !has_local_state_machine_snapshot(&active)? {
            return Err(StoreError::Migration(format!(
                "the state machine database {} is missing and there is no local snapshot to \
                 restore it from; starting would bring the node up without its activated data. \
                 Restore this node from a backup, or remove it from the cluster and join it again",
                database.display()
            )));
        }
        tracing::warn!(
            database = %database.display(),
            "the state machine database is missing after an ungraceful shutdown; Hiqlite \
             restores it from the latest local snapshot, replays the local Raft log, and catches \
             up from the leader if this node has peers"
        );
        return Ok(());
    };
    if admitted_peers > 0 {
        if address_changed {
            return Err(StoreError::Migration(format!(
                "cluster.advertise_host cannot change after another voter or learner exists \
                 ({admitted_peers} other node(s) are admitted); use a future online \
                 membership-reconfiguration path instead"
            )));
        }
        // Ungraceful shutdown with peers: rebuilding one-node Raft metadata
        // here would eject them. Hiqlite rebuilds this node from the leader.
        tracing::warn!(
            admitted_peers,
            "recovering from an ungraceful shutdown by catching up from the cluster; during the \
             first rollout of this recovery fix, update every voter before restarting a \
             crash-recovering majority because an old leader retains the old sender deadline"
        );
        return Ok(());
    }
    let desired = configured_local_peer(config, identity.raft_id)?;
    let backup = config
        .storage
        .data_dir
        .join(HIQLITE_READDRESS_BACKUP_DIRNAME);
    if path_exists(&backup)? {
        return Err(StoreError::Migration(format!(
            "refusing readdress because recovery directory {} already exists",
            backup.display()
        )));
    }

    // The daemon lock proves no voter is running from this directory. Snapshot
    // the closed SQLite state machine directly and clear only Hiqlite's private
    // applied-log metadata, matching its own backup implementation. The next
    // open initializes a new one-voter Raft log around unchanged application
    // rows and validates instance.id before the old target is removed.
    remove_abandoned_incoming(&config.storage.data_dir)?;
    let incoming = config.storage.data_dir.join(HIQLITE_INCOMING_DIRNAME);
    std::fs::create_dir_all(&incoming)
        .map_err(|error| migration_io("creating", &incoming, error))?;
    let state_target = incoming
        .join("state_machine")
        .join("db")
        .join(HIQLITE_DATABASE_FILENAME);
    if let Err(error) = snapshot_hiqlite_state_machine(
        &active
            .join("state_machine")
            .join("db")
            .join(HIQLITE_DATABASE_FILENAME),
        &state_target,
    ) {
        let _ = remove_abandoned_incoming(&config.storage.data_dir);
        return Err(error);
    }

    // telemetry.db is node-local, but it still contains useful continuity for
    // status and should survive a membership-address repair.
    let telemetry_target = incoming.join("telemetry.db");
    if let Err(error) = snapshot_sqlite_file(&active.join("telemetry.db"), &telemetry_target) {
        let _ = remove_abandoned_incoming(&config.storage.data_dir);
        return Err(error);
    }

    write_activation_marker(&incoming, &marker)?;
    verify_state_machine_snapshot_identity(&state_target, &marker.cluster_id)?;
    let membership = LocalMembership {
        version: local_membership_version(ClusterRole::Voter),
        cluster_id: identity.cluster_id.clone(),
        node_id: identity.node_id.clone(),
        raft_id: identity.raft_id,
        local: desired.clone(),
        bootstrap: vec![desired],
        join_token_digest: existing_membership.and_then(|membership| membership.join_token_digest),
        role: ClusterRole::Voter,
    };
    sync_directory(&incoming)?;

    write_readdress_record(&config.storage.data_dir, &membership)?;
    std::fs::rename(&active, &backup)
        .map_err(|error| migration_io("parking pre-readdress target", &backup, error))?;
    if let Err(error) = std::fs::rename(&incoming, &active) {
        let restore = std::fs::rename(&backup, &active);
        return Err(match restore {
            Ok(()) => migration_io("activating readdressed target", &active, error),
            Err(restore) => StoreError::Migration(format!(
                "activating readdressed target {} failed: {error}; restoring {} also failed: \
                 {restore}",
                active.display(),
                backup.display()
            )),
        });
    }
    sync_directory(&config.storage.data_dir)?;
    write_local_membership(&config.storage.data_dir, &membership)?;
    Ok(())
}

/// Count admitted cluster nodes other than this one, read directly from the
/// closed replicated state machine.
///
/// The daemon lock proves no voter is running, so this is a consistent read of
/// committed state: `redeem` inserts an admitted peer into `cluster_nodes`
/// before answering the joining node, and `remove_voter` tombstones it with
/// `removed_at`. A store activated before the membership schema existed has no
/// such table, which means no peer was ever admitted.
///
/// `None` means the state machine database is absent: the count is unknown,
/// not zero, and the caller must not treat the node as a sole voter.
#[cfg(feature = "hiqlite-store")]
fn admitted_peer_count(active: &Path, raft_id: u64) -> Result<Option<u64>, StoreError> {
    let database = active
        .join("state_machine")
        .join("db")
        .join(HIQLITE_DATABASE_FILENAME);
    if !path_exists(&database)? {
        return Ok(None);
    }
    let connection = Connection::open_with_flags(
        &database,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| {
        StoreError::Migration(format!(
            "opening state machine {} to check admitted nodes: {error}",
            database.display()
        ))
    })?;
    let table_exists = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'cluster_nodes'",
            (),
            |row| row.get::<_, i64>(0),
        )
        .map_err(|error| {
            StoreError::Migration(format!("inspecting replicated membership schema: {error}"))
        })?;
    if table_exists == 0 {
        return Ok(Some(0));
    }
    let peers = connection
        .query_row(
            "SELECT COUNT(*) FROM cluster_nodes WHERE removed_at IS NULL AND raft_id != ?1",
            [raft_id as i64],
            |row| row.get::<_, i64>(0),
        )
        .map_err(|error| {
            StoreError::Migration(format!("reading replicated cluster node records: {error}"))
        })?;
    Ok(Some(peers.max(0) as u64))
}

/// Whether Hiqlite can rebuild a missing state machine database at startup
/// from a local image: a pending snapshot it will recover, or a `current`
/// pointer naming a snapshot file that exists. Mirrors the order
/// `StateMachineSqlite::new` in vendor/hiqlite follows; a pointer of `none`
/// means no snapshot has been taken yet.
#[cfg(feature = "hiqlite-store")]
fn has_local_state_machine_snapshot(active: &Path) -> Result<bool, StoreError> {
    let snapshots = active.join("state_machine").join("snapshots");
    if path_exists(&snapshots.join("pending"))? {
        return Ok(true);
    }
    let pointer = snapshots.join("current");
    let value = match std::fs::read_to_string(&pointer) {
        Ok(value) => value,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(migration_io("reading", &pointer, error)),
    };
    let Ok(id) = uuid::Uuid::parse_str(value.trim()) else {
        return Ok(false);
    };
    path_exists(&snapshots.join(id.to_string()))
}

/// Whether the snapshot Hiqlite would restore can be read from end to end.
/// Hiqlite deletes the database before it opens that snapshot, so a sole voter
/// must not give up a damaged database for a snapshot that is damaged too.
#[cfg(feature = "hiqlite-store")]
fn has_intact_state_machine_snapshot(active: &Path) -> Result<bool, StoreError> {
    if !has_local_state_machine_snapshot(active)? {
        return Ok(false);
    }
    let snapshots = active.join("state_machine").join("snapshots");
    let pending = snapshots.join("pending");
    let pointer = if path_exists(&pending)? {
        pending
    } else {
        snapshots.join("current")
    };
    let value = std::fs::read_to_string(&pointer)
        .map_err(|error| migration_io("reading", &pointer, error))?;
    let Ok(id) = uuid::Uuid::parse_str(value.trim()) else {
        return Ok(false);
    };
    let snapshot = snapshots.join(id.to_string());
    let verdict = Connection::open_with_flags(
        &snapshot,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .and_then(|connection| {
        connection.query_row("SELECT data FROM _metadata WHERE key = 'meta'", [], |_| {
            Ok(())
        })?;
        connection.query_row("PRAGMA quick_check(1)", [], |row| row.get::<_, String>(0))
    });
    let intact = matches!(&verdict, Ok(verdict) if verdict == "ok");
    if !intact {
        tracing::error!(
            snapshot = %snapshot.display(),
            ?verdict,
            "the local state-machine snapshot is damaged"
        );
    }
    Ok(intact)
}

#[cfg(feature = "hiqlite-store")]
fn snapshot_hiqlite_state_machine(source: &Path, target: &Path) -> Result<(), StoreError> {
    snapshot_sqlite_file(source, target)?;
    let connection = Connection::open(target).map_err(|error| {
        StoreError::Migration(format!(
            "opening readdressed state-machine snapshot {}: {error}",
            target.display()
        ))
    })?;
    connection
        .execute("DELETE FROM _metadata", ())
        .map_err(|error| {
            StoreError::Migration(format!(
                "resetting readdressed Raft state-machine metadata: {error}"
            ))
        })?;
    connection
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE;")
        .map_err(|error| {
            StoreError::Migration(format!(
                "canonicalizing readdressed state-machine snapshot: {error}"
            ))
        })?;
    drop(connection);
    crate::storage::durability::sync_regular(target)
        .map_err(|error| migration_io("syncing", target, error))
}

#[cfg(feature = "hiqlite-store")]
fn verify_state_machine_snapshot_identity(
    snapshot: &Path,
    expected: &str,
) -> Result<(), StoreError> {
    let connection = Connection::open_with_flags(
        snapshot,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| {
        StoreError::Migration(format!(
            "opening readdressed state-machine snapshot {}: {error}",
            snapshot.display()
        ))
    })?;
    let actual = connection
        .query_row(
            "SELECT value FROM settings WHERE key = 'instance.id'",
            (),
            |row| row.get::<_, String>(0),
        )
        .map_err(|error| {
            StoreError::Migration(format!(
                "reading instance.id from readdressed state-machine snapshot: {error}"
            ))
        })?;
    if actual != expected {
        return Err(StoreError::Identity(format!(
            "readdressed state-machine instance.id is {actual}, expected {expected}"
        )));
    }
    Ok(())
}

/// Turn one already-open Raft snapshot into a portable, checksummed archive.
///
/// The caller opens the snapshot before calling this function. Keeping that
/// descriptor alive is the ownership contract: Hiqlite may unlink a
/// superseded generation while this copy runs, but it cannot change the bytes
/// reached through the descriptor.
#[cfg(feature = "hiqlite-store")]
#[allow(clippy::too_many_arguments)] // one immutable provenance field per manifest source
pub fn build_cluster_backup_artifact(
    mut snapshot: File,
    destination: &Path,
    data_dir: &Path,
    credential_key_source: Option<&Path>,
    node_id: &str,
    credential_key_id: Option<&str>,
    binary_version: &str,
    minimum_applied_index: u64,
) -> Result<(PathBuf, ClusterBackupManifest), StoreError> {
    if !destination.is_absolute() || !destination.is_dir() {
        return Err(StoreError::Migration(format!(
            "backup destination {} must be an existing absolute directory",
            destination.display()
        )));
    }
    let active = data_dir.join(HIQLITE_ACTIVE_DIRNAME);
    let activation = read_activation_marker(&active)?;
    let built_at_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64;
    let short_cluster: String = activation.cluster_id.chars().take(12).collect();
    let built_at_name = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
    let artifact_name = format!("plurx-backup-{built_at_name}-{short_cluster}");
    let staging = destination.join(format!(".{artifact_name}.{}.tmp", uuid::Uuid::new_v4()));
    let published = destination.join(&artifact_name);
    if published.exists() {
        return Err(StoreError::Migration(format!(
            "backup artefact {} already exists",
            published.display()
        )));
    }
    std::fs::create_dir(&staging)
        .map_err(|error| migration_io("creating backup staging directory", &staging, error))?;
    #[cfg(unix)]
    std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o700))
        .map_err(|error| migration_io("protecting", &staging, error))?;

    let image = staging.join(SQLITE_FILENAME);
    let result = (|| {
        let mut target = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&image)
            .map_err(|error| migration_io("creating", &image, error))?;
        std::io::copy(&mut snapshot, &mut target)
            .and_then(|_| target.sync_all())
            .map_err(|error| migration_io("copying snapshot into", &image, error))?;

        let connection = Connection::open(&image).map_err(|error| {
            StoreError::Migration(format!("opening backup image {}: {error}", image.display()))
        })?;
        let metadata: Vec<u8> = connection
            .query_row("SELECT data FROM _metadata WHERE key='meta'", (), |row| {
                row.get(0)
            })
            .map_err(|error| StoreError::Migration(format!("reading backup Raft cut: {error}")))?;
        let (metadata, _): (hiqlite::StateMachineData, usize) =
            bincode::serde::decode_from_slice(&metadata, bincode::config::legacy()).map_err(
                |error| StoreError::Migration(format!("decoding backup Raft cut: {error}")),
            )?;
        let last_applied = metadata.last_applied_log_id.ok_or_else(|| {
            StoreError::Migration("backup snapshot has no applied Raft position".to_owned())
        })?;
        if last_applied.index < minimum_applied_index {
            return Err(StoreError::Migration(format!(
                "backup snapshot cut {} is older than requested applied index {minimum_applied_index}",
                last_applied.index
            )));
        }
        let membership = metadata.last_membership.membership();
        let voters: BTreeSet<u64> = membership.voter_ids().collect();
        let learners = membership
            .nodes()
            .map(|(id, _)| *id)
            .filter(|id| !voters.contains(id))
            .collect::<Vec<_>>();

        connection
            .execute("DELETE FROM _metadata", ())
            .map_err(|error| {
                StoreError::Migration(format!("removing private Raft metadata: {error}"))
            })?;
        connection
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE;")
            .map_err(|error| {
                StoreError::Migration(format!("canonicalizing backup image: {error}"))
            })?;
        let integrity_check: String = connection
            .query_row("PRAGMA integrity_check", (), |row| row.get(0))
            .map_err(|error| StoreError::Migration(format!("checking backup image: {error}")))?;
        if integrity_check != "ok" {
            return Err(StoreError::Migration(format!(
                "backup image integrity_check returned {integrity_check:?}"
            )));
        }
        let mut table_counts = BTreeMap::new();
        for table in [
            "users",
            "tokens",
            "libraries",
            "items",
            "files",
            "watch_state",
            "dvr_schedules",
            "library_channels",
        ] {
            let exists: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [table],
                    |row| row.get(0),
                )
                .map_err(|error| {
                    StoreError::Migration(format!("checking table {table}: {error}"))
                })?;
            let count = if exists == 0 {
                0
            } else {
                connection
                    .query_row(&format!("SELECT COUNT(*) FROM {table}"), (), |row| {
                        row.get::<_, i64>(0)
                    })
                    .map_err(|error| {
                        StoreError::Migration(format!("counting backup table {table}: {error}"))
                    })?
                    .max(0) as u64
            };
            table_counts.insert(table.to_owned(), count);
        }
        drop(connection);
        File::open(&image)
            .and_then(|file| file.sync_all())
            .map_err(|error| migration_io("syncing", &image, error))?;
        let image_sha256 = sha256_file(&image)?;
        let image_bytes = std::fs::metadata(&image)
            .map_err(|error| migration_io("reading metadata for", &image, error))?
            .len();

        let copied_key_id = match credential_key_source {
            Some(key_source) => {
                // Load first: this both refuses a disappeared/non-regular key
                // and binds the manifest to the bytes we are about to copy.
                // A disappearance between load and copy fails the build and
                // the staging directory is removed rather than published.
                let source_key = CredentialKey::load(key_source)
                    .map_err(|error| StoreError::Identity(error.to_string()))?;
                if credential_key_id.is_some_and(|expected| expected != source_key.id()) {
                    return Err(StoreError::Identity(format!(
                        "backup requested credential key {}, but source {} holds key {}",
                        credential_key_id.unwrap_or_default(),
                        key_source.display(),
                        source_key.id()
                    )));
                }
                let key_target = staging.join(crate::secrets::CREDENTIAL_KEY_FILENAME);
                std::fs::copy(key_source, &key_target).map_err(|error| {
                    migration_io("copying credential key to", &key_target, error)
                })?;
                #[cfg(unix)]
                std::fs::set_permissions(&key_target, std::fs::Permissions::from_mode(0o600))
                    .map_err(|error| migration_io("protecting", &key_target, error))?;
                File::open(&key_target)
                    .and_then(|file| file.sync_all())
                    .map_err(|error| migration_io("syncing", &key_target, error))?;
                Some(source_key.id().to_owned())
            }
            None if credential_key_id.is_some() => {
                return Err(StoreError::Identity(format!(
                    "backup manifest would declare credential key {} without a source key file",
                    credential_key_id.unwrap_or_default()
                )));
            }
            None => None,
        };

        let manifest = ClusterBackupManifest {
            schema_version: 1,
            cluster_id: activation.cluster_id,
            node_id: node_id.to_owned(),
            built_at_unix_ms,
            binary_version: binary_version.to_owned(),
            replicated_schema_version: activation.replicated_schema_version,
            raft_cut: ClusterBackupRaftCut {
                term: last_applied.leader_id.term,
                index: last_applied.index,
                voters: voters.into_iter().collect(),
                learners,
            },
            image_sha256,
            image_bytes,
            integrity_check,
            table_counts,
            credential_key_id: copied_key_id,
        };
        let mut manifest_bytes = serde_json::to_vec_pretty(&manifest)
            .map_err(|error| StoreError::Migration(format!("encoding backup manifest: {error}")))?;
        manifest_bytes.push(b'\n');
        write_private_file(&staging.join("manifest.json"), &manifest_bytes)?;

        let mut sums = vec![
            format!(
                "{}  manifest.json",
                sha256_file(&staging.join("manifest.json"))?
            ),
            format!("{}  {SQLITE_FILENAME}", manifest.image_sha256),
        ];
        let key = staging.join(crate::secrets::CREDENTIAL_KEY_FILENAME);
        if key.exists() {
            sums.push(format!(
                "{}  {}",
                sha256_file(&key)?,
                crate::secrets::CREDENTIAL_KEY_FILENAME
            ));
        }
        sums.push(String::new());
        write_private_file(&staging.join("SHA256SUMS"), sums.join("\n").as_bytes())?;
        sync_directory(&staging)?;
        std::fs::rename(&staging, &published)
            .map_err(|error| migration_io("publishing backup artefact", &published, error))?;
        sync_directory(destination)?;
        Ok((published.clone(), manifest))
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

/// Verify a portable archive without changing it or any data directory.
#[cfg(feature = "hiqlite-store")]
pub fn verify_cluster_backup_archive(
    archive: &Path,
    credential_key_override: Option<&Path>,
) -> Result<ClusterRestoreReport, StoreError> {
    let manifest = verified_backup_manifest(archive)?;
    let connection = open_verified_backup_image(archive, &manifest)?;
    verify_backup_key(
        &connection,
        archive,
        credential_key_override,
        manifest.credential_key_id.as_deref(),
    )?;
    Ok(ClusterRestoreReport {
        cluster_id: manifest.cluster_id,
        source_built_at_unix_ms: manifest.built_at_unix_ms,
        node_id: None,
        remapped_files: 0,
        remapped_libraries: 0,
        remapped_dvr_recordings: 0,
        verified_only: true,
    })
}

/// Restore a portable archive into a fresh, fenced one-voter data directory.
///
/// This function is deliberately offline. It takes the same advisory lock as
/// daemon startup and refuses any pre-existing Hiqlite target before writing.
#[cfg(feature = "hiqlite-store")]
pub async fn restore_cluster_backup_archive(
    archive: &Path,
    config: &Config,
    remaps: &[(PathBuf, PathBuf)],
    credential_key_override: Option<&Path>,
) -> Result<ClusterRestoreReport, StoreError> {
    let manifest = verified_backup_manifest(archive)?;
    if manifest.replicated_schema_version > AUTH_SCHEMA_VERSION {
        return Err(StoreError::Migration(format!(
            "source database schema is v{}, but this binary only knows v{}; refusing clustering import without changing {}",
            manifest.replicated_schema_version,
            AUTH_SCHEMA_VERSION,
            config.storage.data_dir.display()
        )));
    }
    std::fs::create_dir_all(&config.storage.data_dir).map_err(|error| {
        migration_io(
            "creating restore data directory",
            &config.storage.data_dir,
            error,
        )
    })?;
    let _daemon_lock = acquire_daemon_lock_within(&config.storage.data_dir, Duration::ZERO).await?;
    let active = config.storage.data_dir.join(HIQLITE_ACTIVE_DIRNAME);
    if path_exists(&active)? {
        return Err(StoreError::Migration(format!(
            "refusing restore because {} already exists",
            active.display()
        )));
    }
    for forbidden in [
        config.storage.data_dir.join(HIQLITE_INCOMING_DIRNAME),
        config
            .storage
            .data_dir
            .join(HIQLITE_READDRESS_BACKUP_DIRNAME),
    ] {
        if path_exists(&forbidden)? {
            return Err(StoreError::Migration(format!(
                "refusing restore because recovery path {} already exists",
                forbidden.display()
            )));
        }
    }

    let incoming = config.storage.data_dir.join(HIQLITE_INCOMING_DIRNAME);
    let database = incoming
        .join("state_machine")
        .join("db")
        .join(HIQLITE_DATABASE_FILENAME);
    std::fs::create_dir_all(database.parent().expect("database has parent"))
        .map_err(|error| migration_io("creating restore target", &incoming, error))?;
    let result = (|| {
        std::fs::copy(archive.join(SQLITE_FILENAME), &database)
            .map_err(|error| migration_io("copying restored image to", &database, error))?;
        let mut connection = Connection::open(&database).map_err(|error| {
            StoreError::Migration(format!(
                "opening restored image {}: {error}",
                database.display()
            ))
        })?;
        verify_backup_key(
            &connection,
            archive,
            credential_key_override,
            manifest.credential_key_id.as_deref(),
        )?;
        let (remapped_files, remapped_libraries, remapped_dvr_recordings) =
            apply_restore_image_changes(&mut connection, &manifest, remaps)?;
        crate::store::sharing::fence_restored_sharing(&connection)?;
        crate::store::remote::fence_restored_remote(&connection)?;
        crate::store::invitations::fence_restored_invitations(&connection)?;
        drop(connection);
        File::open(&database)
            .and_then(|file| file.sync_all())
            .map_err(|error| migration_io("syncing", &database, error))?;

        let key_source = credential_key_override
            .map(Path::to_path_buf)
            .unwrap_or_else(|| archive.join(crate::secrets::CREDENTIAL_KEY_FILENAME));
        if key_source.exists() {
            let target = config
                .storage
                .data_dir
                .join(crate::secrets::CREDENTIAL_KEY_FILENAME);
            if target.exists() {
                if sha256_file(&target)? != sha256_file(&key_source)? {
                    return Err(StoreError::Migration(format!(
                        "refusing to replace different existing credential key {}",
                        target.display()
                    )));
                }
            } else {
                std::fs::copy(&key_source, &target)
                    .map_err(|error| migration_io("copying credential key to", &target, error))?;
            }
            #[cfg(unix)]
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600))
                .map_err(|error| migration_io("protecting", &target, error))?;
        }

        let identity = super::initialize_join_identity(
            &config.storage.data_dir,
            &manifest.cluster_id,
            super::SINGLE_VOTER_RAFT_ID,
        )?;
        let local = configured_local_peer(config, identity.raft_id)?;
        project_restored_observation_identity(&database, &identity, &local)?;
        File::open(&database)
            .and_then(|file| file.sync_all())
            .map_err(|error| {
                migration_io("syncing restored observation identity", &database, error)
            })?;
        let membership = LocalMembership {
            version: local_membership_version(ClusterRole::Voter),
            cluster_id: manifest.cluster_id.clone(),
            node_id: identity.node_id.clone(),
            raft_id: identity.raft_id,
            local: local.clone(),
            bootstrap: vec![local],
            join_token_digest: None,
            role: ClusterRole::Voter,
        };
        let marker = ActivationMarker {
            marker_version: ACTIVATION_MARKER_VERSION,
            cluster_id: manifest.cluster_id.clone(),
            source_backup_sha256: manifest.image_sha256.clone(),
            source_schema_version: manifest.replicated_schema_version,
            replicated_schema_version: manifest.replicated_schema_version,
            imported_rows: manifest.table_counts.values().sum(),
            table_hashes: vec![SqliteImportTableDigest {
                table: "restore_image".to_owned(),
                row_count: manifest.table_counts.values().sum(),
                sha256: manifest.image_sha256.clone(),
            }],
            admitted_role: Some(ClusterRole::Voter),
        };
        write_activation_marker(&incoming, &marker)?;
        sync_directory(&incoming)?;
        load_or_create_secrets(&config.storage.data_dir)?;
        load_or_create_activity_signing_key(&config.storage.data_dir)?;
        write_local_membership(&config.storage.data_dir, &membership)?;
        ensure_activated_source_record(&config.storage.data_dir, &marker)?;
        std::fs::rename(&incoming, &active)
            .map_err(|error| migration_io("publishing restored target", &active, error))?;
        sync_directory(&config.storage.data_dir)?;
        Ok(ClusterRestoreReport {
            cluster_id: manifest.cluster_id.clone(),
            source_built_at_unix_ms: manifest.built_at_unix_ms,
            node_id: Some(identity.node_id),
            remapped_files,
            remapped_libraries,
            remapped_dvr_recordings,
            verified_only: false,
        })
    })();
    if result.is_err() {
        let _ = remove_directory_if_present(&incoming);
    }
    result
}

/// Offline restore alone owns this verified, locked fresh image. Project only
/// its newly minted observation identity; timestamp zero and no capabilities
/// confer neither serving permission nor purpose-key readiness. Runtime joins
/// retain their original token-bound guards byte for byte.
#[cfg(feature = "hiqlite-store")]
fn project_restored_observation_identity(
    database: &Path,
    identity: &super::ClusterIdentity,
    local: &ClusterPeer,
) -> Result<(), StoreError> {
    let mut connection = Connection::open(database)?;
    let present: i64 = connection.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='cluster_nodes'",
        [],
        |row| row.get(0),
    )?;
    if present == 0 {
        return Ok(());
    }
    let tx = connection.transaction()?;
    let expected: Vec<_> = super::membership::sharing_member_admission_guard_schema()
        .into_iter()
        .filter(|sql| sql.contains("_node_insert_guard "))
        .collect();
    let mut originals = Vec::new();
    for (sql, capability) in expected.iter().zip([
        super::membership::SHARING_SESSION_PRINCIPAL_CAPABILITY,
        super::membership::SHARING_CATALOGUE_ITEM_IDENTITY_CAPABILITY,
        super::membership::SHARING_PURPOSE_KEYS_CAPABILITY,
    ]) {
        let name = sql
            .split_whitespace()
            .nth(5)
            .expect("canonical trigger name");
        let stored: Option<String> = tx
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='trigger' AND name=?1",
                [name],
                |row| row.get(0),
            )
            .optional()?;
        let installed: bool = tx.query_row(
            &format!(
                "SELECT ({})",
                super::membership::sharing_installed_marker_predicate(capability)
            ),
            [],
            |row| row.get(0),
        )?;
        match stored {
            Some(stored) if stored == sql.replace(" IF NOT EXISTS", "") => {
                originals.push((name.to_owned(), stored))
            }
            None if !installed => {}
            _ => {
                return Err(StoreError::Migration(
                    "restored image has a missing or noncanonical sharing node admission guard"
                        .into(),
                ));
            }
        }
    }
    let extra: i64 = tx.query_row("SELECT count(*) FROM sqlite_master WHERE type='trigger' AND name GLOB 'cluster_sharing_*_node_insert_guard'", [], |row| row.get(0))?;
    if extra != originals.len() as i64 {
        return Err(StoreError::Migration(
            "restored image has an unknown sharing node admission guard".into(),
        ));
    }
    let empty: i64 = tx.query_row("SELECT count(*) FROM cluster_nodes", [], |row| row.get(0))?;
    let capabilities: i64 = tx.query_row(
        "SELECT count(*) FROM cluster_node_capabilities",
        [],
        |row| row.get(0),
    )?;
    if empty != 0 || capabilities != 0 || identity.raft_id != super::SINGLE_VOTER_RAFT_ID {
        return Err(StoreError::Migration(
            "restored observation identity requires a cleared sole-voter image".into(),
        ));
    }
    let quote = |value: &str| value.replace('\'', "''");
    for (name, _) in &originals {
        tx.execute_batch(&format!("DROP TRIGGER {name}; CREATE TRIGGER {name} BEFORE INSERT ON cluster_nodes WHEN (NEW.node_id='{}' AND NEW.raft_id={} AND NEW.api_address='{}' AND NEW.raft_address='{}' AND NEW.last_seen_at=0 AND NEW.removed_at IS NULL AND NEW.role='voter' AND NOT EXISTS(SELECT 1 FROM cluster_nodes) AND NOT EXISTS(SELECT 1 FROM cluster_node_capabilities)) IS NOT 1 BEGIN SELECT RAISE(ABORT,'restore bootstrap identity mismatch'); END;", quote(&identity.node_id), identity.raft_id, quote(&local.api_address), quote(&local.raft_address)))?;
    }
    #[cfg(test)]
    if !originals.is_empty() {
        for (raft_id, role) in [(identity.raft_id as i64, None), (99, Some("voter"))] {
            let refused = tx.execute("INSERT INTO cluster_nodes(node_id,raft_id,raft_address,api_address,last_seen_at,removed_at,role) VALUES(?1,?2,?3,?4,0,NULL,?5)", rusqlite::params![identity.node_id,raft_id,local.raft_address,local.api_address,role]).expect_err("temporary restore guard must reject NULL and a foreign tuple");
            assert!(refused
                .to_string()
                .contains("restore bootstrap identity mismatch"));
        }
    }
    tx.execute("INSERT INTO cluster_nodes(node_id,raft_id,raft_address,api_address,last_seen_at,removed_at,role) VALUES(?1,?2,?3,?4,0,NULL,'voter')", rusqlite::params![identity.node_id,identity.raft_id as i64,local.raft_address,local.api_address])?;
    for (name, original) in &originals {
        tx.execute_batch(&format!("DROP TRIGGER {name}; {original};"))?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(feature = "hiqlite-store")]
fn verified_backup_manifest(archive: &Path) -> Result<ClusterBackupManifest, StoreError> {
    let archive_metadata = std::fs::symlink_metadata(archive)
        .map_err(|error| migration_io("inspecting backup archive", archive, error))?;
    if !archive.is_absolute()
        || !archive_metadata.file_type().is_dir()
        || archive_metadata.file_type().is_symlink()
    {
        return Err(StoreError::Migration(format!(
            "backup archive {} must be an existing absolute directory",
            archive.display()
        )));
    }
    let manifest_path = archive.join("manifest.json");
    require_regular_archive_file(&manifest_path)?;
    let bytes = std::fs::read(&manifest_path)
        .map_err(|error| migration_io("reading", &manifest_path, error))?;
    if bytes.len() > 1024 * 1024 {
        return Err(StoreError::Migration(
            "backup manifest is oversized".to_owned(),
        ));
    }
    let manifest: ClusterBackupManifest = serde_json::from_slice(&bytes)
        .map_err(|error| StoreError::Migration(format!("decoding backup manifest: {error}")))?;
    if manifest.schema_version != 1 || manifest.cluster_id.trim().is_empty() {
        return Err(StoreError::Migration(
            "backup manifest version or cluster identity is unsupported".to_owned(),
        ));
    }
    let image = archive.join(SQLITE_FILENAME);
    require_regular_archive_file(&image)?;
    let actual_hash = sha256_file(&image)?;
    let actual_bytes = std::fs::metadata(&image)
        .map_err(|error| migration_io("reading metadata for", &image, error))?
        .len();
    if actual_hash != manifest.image_sha256 || actual_bytes != manifest.image_bytes {
        return Err(StoreError::Migration(
            "backup image does not match manifest hash and size".to_owned(),
        ));
    }
    let sums_path = archive.join("SHA256SUMS");
    require_regular_archive_file(&sums_path)?;
    let sums = std::fs::read_to_string(&sums_path)
        .map_err(|error| migration_io("reading", &sums_path, error))?;
    if sums.len() > 16 * 1024 {
        return Err(StoreError::Migration(
            "backup checksum list is oversized".to_owned(),
        ));
    }
    for name in ["manifest.json", SQLITE_FILENAME] {
        let expected = sha256_file(&archive.join(name))?;
        if !sums
            .lines()
            .any(|line| line == format!("{expected}  {name}"))
        {
            return Err(StoreError::Migration(format!(
                "backup checksum list does not verify {name}"
            )));
        }
    }
    let key = archive.join(crate::secrets::CREDENTIAL_KEY_FILENAME);
    match (manifest.credential_key_id.as_deref(), key.exists()) {
        (Some(expected_id), false) => {
            return Err(StoreError::Identity(format!(
                "backup manifest names credential key {expected_id}, but credentials.key is missing"
            )));
        }
        (None, true) => {
            return Err(StoreError::Identity(
                "backup contains credentials.key, but the manifest declares no credential key"
                    .to_owned(),
            ));
        }
        _ => {}
    }
    if key.exists() {
        require_regular_archive_file(&key)?;
        let expected = sha256_file(&key)?;
        let name = crate::secrets::CREDENTIAL_KEY_FILENAME;
        if !sums
            .lines()
            .any(|line| line == format!("{expected}  {name}"))
        {
            return Err(StoreError::Migration(
                "backup checksum list does not verify credentials.key".to_owned(),
            ));
        }
    }
    Ok(manifest)
}

#[cfg(feature = "hiqlite-store")]
fn require_regular_archive_file(path: &Path) -> Result<(), StoreError> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|error| migration_io("inspecting backup member", path, error))?;
    if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
        return Err(StoreError::Migration(format!(
            "backup member {} must be a regular file, not a link or special file",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(feature = "hiqlite-store")]
fn open_verified_backup_image(
    archive: &Path,
    manifest: &ClusterBackupManifest,
) -> Result<Connection, StoreError> {
    let image = archive.join(SQLITE_FILENAME);
    let connection = Connection::open_with_flags(
        &image,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| StoreError::Migration(format!("opening backup image: {error}")))?;
    let integrity: String = connection
        .query_row("PRAGMA integrity_check", (), |row| row.get(0))
        .map_err(|error| StoreError::Migration(format!("checking backup image: {error}")))?;
    if integrity != "ok" || manifest.integrity_check != "ok" {
        return Err(StoreError::Migration(format!(
            "backup image integrity_check returned {integrity:?}"
        )));
    }
    verify_state_machine_snapshot_identity(&image, &manifest.cluster_id)?;
    Ok(connection)
}

#[cfg(feature = "hiqlite-store")]
fn verify_backup_key(
    connection: &Connection,
    archive: &Path,
    credential_key_override: Option<&Path>,
    expected_key_id: Option<&str>,
) -> Result<(), StoreError> {
    let mut census = SealedRowCensus::default();
    let exists: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='trakt_auth'",
            (),
            |row| row.get(0),
        )
        .map_err(|error| StoreError::Migration(format!("checking Trakt rows: {error}")))?;
    if exists != 0 {
        let mut statement = connection
            .prepare("SELECT access_token, refresh_token FROM trakt_auth")
            .map_err(|error| StoreError::Migration(format!("reading Trakt rows: {error}")))?;
        let rows = statement
            .query_map((), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| StoreError::Migration(format!("reading Trakt rows: {error}")))?;
        for row in rows {
            let (access, refresh) =
                row.map_err(|error| StoreError::Migration(format!("reading Trakt row: {error}")))?;
            census.observe_row(
                &crate::secrets::SealedSecret::from_stored(access),
                &crate::secrets::SealedSecret::from_stored(refresh),
            );
        }
    }
    for (table, columns) in [
        ("sharing_imports", "credential_envelope,claim_envelope"),
        ("sharing_import_rotations", "credential_envelope"),
        (
            "sharing_relay_upstream",
            "capability_envelope,dispatch_envelope",
        ),
        ("plex_accounts", "token"),
        ("sharing_plex_imports", "token_envelope"),
    ] {
        let exists: i64 = connection.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
            [table],
            |r| r.get(0),
        )?;
        if exists == 0 {
            continue;
        }
        let mut statement = connection.prepare(&format!("SELECT {columns} FROM {table}"))?;
        let count = statement.column_count();
        let rows = statement.query_map([], |row| {
            (0..count)
                .map(|i| row.get::<_, Option<String>>(i))
                .collect::<rusqlite::Result<Vec<_>>>()
        })?;
        for row in rows {
            let envelopes: Vec<_> = row?
                .into_iter()
                .flatten()
                .map(crate::secrets::SealedSecret::from_stored)
                .collect();
            census.observe_envelopes(table, &envelopes.iter().collect::<Vec<_>>());
        }
    }
    let purpose_material = crate::store::sharing_purpose_keys::connection_material(connection)?;
    if let Some(material) = &purpose_material {
        material.observe(&mut census);
    }
    let key = credential_key_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| archive.join(crate::secrets::CREDENTIAL_KEY_FILENAME));
    if !key.exists() {
        if let Some(expected) = expected_key_id {
            return Err(StoreError::Identity(format!(
                "backup manifest names credential key {expected}, but {} is missing",
                key.display()
            )));
        }
        if census.sealed_rows() == 0 {
            return Ok(());
        }
    }
    let key = secrets::load_existing_credential_key(&key, &census)
        .map_err(|error| StoreError::Identity(error.to_string()))?;
    if expected_key_id.is_some_and(|expected| expected != key.id()) {
        return Err(StoreError::Identity(format!(
            "backup manifest names credential key {}, but the supplied key is {}",
            expected_key_id.unwrap_or_default(),
            key.id()
        )));
    }
    if let Some(material) = purpose_material {
        material.verify(&key)?;
    }
    Ok(())
}

/// Empty the tables that fence or coordinate work between the nodes of the
/// cluster the archive came from: its members, their lifecycle operations,
/// the join tokens it issued, and its playback and job leases.
///
/// Replicated delete guards protect some of these rows from old coordinators
/// by silently ignoring the delete, so the order matters and every table is
/// checked afterwards: a row that survives here would outlive the node it
/// names and fence the restored cluster for good.
#[cfg(feature = "hiqlite-store")]
fn clear_restored_coordination(transaction: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    let exists = |table: &str| {
        transaction
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                [table],
                |row| row.get::<_, bool>(0),
            )
            .map_err(|error| {
                StoreError::Migration(format!("checking restore table {table}: {error}"))
            })
    };
    // `cluster_operation_lease_delete_intent_guard` accepts a delete only with
    // the claim's transaction-local intent; the loop clears both.
    if exists("cluster_operation_leases")? && exists("cluster_operation_lease_intents")? {
        transaction
            .execute(
                "INSERT INTO cluster_operation_lease_intents(claim_id)
                 SELECT claim_id FROM cluster_operation_leases WHERE 1
                 ON CONFLICT(claim_id) DO NOTHING",
                (),
            )
            .map_err(|error| {
                StoreError::Migration(format!("releasing restored operation lease: {error}"))
            })?;
    }
    for table in [
        "media_session_requests",
        "media_session_preparations",
        "media_session_terminal_acks",
        "quality_cancellation_receipts",
        "continuous_quality_ledgers",
        "quality_preparation_owners",
        "media_session_producer_recovery",
        "media_playback_pointers",
        "media_sessions",
        "job_leases",
        "cluster_operation_leases",
        "cluster_operation_lease_intents",
        // Attempts before removals: `cluster_node_removal_attempt_delete_guard`
        // ignores the delete of a removal while an attempt references it. The
        // same references arm `cluster_node_removal_owner_delete_guard` on
        // `settings`; those owner fences are kept, because restored work rows
        // can still name the dead owner.
        "cluster_node_removal_attempts",
        "cluster_node_removals",
        "cluster_node_removal_intents",
        // Each of these also refuses lifecycle work until its node finishes
        // or leaves, which a node of the source cluster never can.
        "cluster_node_maintenance",
        "cluster_node_promotions",
        "cluster_node_join_staging",
        "cluster_join_tokens",
        "cluster_node_capabilities",
        "cluster_nodes",
    ] {
        if !exists(table)? {
            continue;
        }
        transaction
            .execute(&format!("DELETE FROM {table}"), ())
            .map_err(|error| {
                StoreError::Migration(format!("clearing restored {table}: {error}"))
            })?;
        let kept: i64 = transaction
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), (), |row| {
                row.get(0)
            })
            .map_err(|error| StoreError::Migration(format!("checking cleared {table}: {error}")))?;
        if kept != 0 {
            return Err(StoreError::Migration(format!(
                "clearing restored {table}: {table} still holds {kept} row(s) of the source \
                 cluster after the delete"
            )));
        }
    }
    Ok(())
}

#[cfg(feature = "hiqlite-store")]
fn apply_restore_image_changes(
    connection: &mut Connection,
    manifest: &ClusterBackupManifest,
    remaps: &[(PathBuf, PathBuf)],
) -> Result<(u64, u64, u64), StoreError> {
    let transaction = connection
        .transaction()
        .map_err(|error| StoreError::Migration(format!("starting restore transaction: {error}")))?;
    let mut remapped_files = 0_u64;
    let mut file_targets = BTreeMap::<String, String>::new();
    {
        let mut statement = transaction
            .prepare("SELECT id, path FROM files ORDER BY id")
            .map_err(|error| StoreError::Migration(format!("reading restored files: {error}")))?;
        let rows = statement
            .query_map((), |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| StoreError::Migration(format!("reading restored files: {error}")))?;
        for row in rows {
            let (id, old) = row.map_err(|error| {
                StoreError::Migration(format!("reading restored file: {error}"))
            })?;
            let new = remap_path(&old, remaps)?;
            if new != old {
                if let Some(collision) = file_targets.insert(new.clone(), old.clone()) {
                    return Err(StoreError::Migration(format!(
                        "restore remap makes file paths {collision:?} and {old:?} collide at {new:?}"
                    )));
                }
                transaction
                    .execute(
                        "UPDATE files SET path=?1 WHERE id=?2",
                        rusqlite::params![new, id],
                    )
                    .map_err(|error| {
                        StoreError::Migration(format!("remapping file {old}: {error}"))
                    })?;
                remapped_files += 1;
            }
        }
    }
    let mut remapped_libraries = 0_u64;
    {
        let mut statement = transaction
            .prepare("SELECT id, paths FROM libraries ORDER BY id")
            .map_err(|error| {
                StoreError::Migration(format!("reading restored libraries: {error}"))
            })?;
        let rows = statement
            .query_map((), |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| {
                StoreError::Migration(format!("reading restored libraries: {error}"))
            })?;
        for row in rows {
            let (id, raw) = row.map_err(|error| {
                StoreError::Migration(format!("reading restored library: {error}"))
            })?;
            let paths: Vec<String> = serde_json::from_str(&raw).map_err(|error| {
                StoreError::Migration(format!("decoding library {id} paths: {error}"))
            })?;
            let rewritten = paths
                .iter()
                .map(|path| remap_path(path, remaps))
                .collect::<Result<Vec<_>, _>>()?;
            if rewritten != paths {
                let encoded = serde_json::to_string(&rewritten).map_err(|error| {
                    StoreError::Migration(format!("encoding library {id} paths: {error}"))
                })?;
                transaction
                    .execute(
                        "UPDATE libraries SET paths=?1 WHERE id=?2",
                        rusqlite::params![encoded, id],
                    )
                    .map_err(|error| {
                        StoreError::Migration(format!("remapping library {id}: {error}"))
                    })?;
                transaction
                    .execute("DELETE FROM library_roots WHERE library_id=?1", [id])
                    .map_err(|error| {
                        StoreError::Migration(format!(
                            "resetting library {id} fingerprint: {error}"
                        ))
                    })?;
                remapped_libraries += 1;
            }
        }
    }
    let mut remapped_dvr_recordings = 0_u64;
    let dvr_recordings_exists: i64 = transaction
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='dvr_recordings'",
            (),
            |row| row.get(0),
        )
        .map_err(|error| {
            StoreError::Migration(format!("checking restored DVR recordings: {error}"))
        })?;
    if dvr_recordings_exists != 0 {
        let mut statement = transaction
            .prepare("SELECT id, path FROM dvr_recordings WHERE path IS NOT NULL ORDER BY id")
            .map_err(|error| {
                StoreError::Migration(format!("reading restored DVR recordings: {error}"))
            })?;
        let rows = statement
            .query_map((), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| {
                StoreError::Migration(format!("reading restored DVR recordings: {error}"))
            })?;
        for row in rows {
            let (id, old) = row.map_err(|error| {
                StoreError::Migration(format!("reading restored DVR recording: {error}"))
            })?;
            let new = remap_path(&old, remaps)?;
            if new != old {
                transaction
                    .execute(
                        "UPDATE dvr_recordings SET path=?1 WHERE id=?2",
                        rusqlite::params![new, id],
                    )
                    .map_err(|error| {
                        StoreError::Migration(format!("remapping DVR recording {old}: {error}"))
                    })?;
                remapped_dvr_recordings += 1;
            }
        }
    }
    remap_dv_recovery_guards(&transaction, remaps)?;
    remap_dv_lost_conversions(&transaction, remaps)?;
    clear_restored_coordination(&transaction)?;
    // Published DVR paths and their manifest must move together. An unchanged
    // old absolute manifest path would hide a valid restored recording.
    let has_tuner_authority: i64 = transaction.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='live_tv_resource_records'", (), |r| r.get(0))
        .map_err(|e| StoreError::Migration(format!("reading restored tuner schema: {e}")))?;
    if has_tuner_authority != 0 {
        let mut statement = transaction
            .prepare("SELECT id,body FROM live_tv_resource_records WHERE kind='capture'")
            .map_err(|e| {
                StoreError::Migration(format!("reading restored capture manifests: {e}"))
            })?;
        let rows = statement
            .query_map((), |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| StoreError::Migration(format!("reading restored capture manifests: {e}")))?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| {
                StoreError::Migration(format!("reading restored capture manifests: {e}"))
            })?;
        drop(statement);
        for (id, body) in rows {
            let mut record: crate::live_tv_resource::Record = serde_json::from_str(&body)
                .map_err(|e| StoreError::Migration(format!("decoding capture manifest: {e}")))?;
            if let crate::live_tv_resource::Record::Capture(capture) = &mut record {
                capture.base_path = remap_path(&capture.base_path, remaps)?;
                capture.published_path = capture
                    .published_path
                    .as_ref()
                    .map(|p| remap_path(p, remaps))
                    .transpose()?;
            }
            transaction
                .execute(
                    "UPDATE live_tv_resource_records SET body=?1 WHERE id=?2",
                    rusqlite::params![
                        serde_json::to_string(&record)
                            .map_err(|e| StoreError::Migration(e.to_string()))?,
                        id
                    ],
                )
                .map_err(|e| StoreError::Migration(format!("remapping capture manifest: {e}")))?;
        }
    }
    transaction
        .execute(
            "INSERT INTO settings(key,value,updated_at) VALUES(?1,?2,?3)
             ON CONFLICT(key) DO UPDATE SET
               value=excluded.value, updated_at=excluded.updated_at",
            rusqlite::params![
                crate::store::keys::CLUSTER_RESTORE_GENERATION,
                manifest.built_at_unix_ms.to_string(),
                manifest.built_at_unix_ms,
            ],
        )
        .map_err(|error| StoreError::Migration(format!("recording restore generation: {error}")))?;
    transaction
        .commit()
        .map_err(|error| StoreError::Migration(format!("committing restore image: {error}")))?;
    let integrity: String = connection
        .query_row("PRAGMA integrity_check", (), |row| row.get(0))
        .map_err(|error| StoreError::Migration(format!("checking restored image: {error}")))?;
    if integrity != "ok" {
        return Err(StoreError::Migration(format!(
            "restored image integrity_check returned {integrity:?}"
        )));
    }
    Ok((remapped_files, remapped_libraries, remapped_dvr_recordings))
}

/// Every guard query joins a guard to its film by `source_path = files.path`,
/// so a guard left at the old path would match no film after a remap, and its
/// recovery copy would be sought where nothing is mounted.
#[cfg(feature = "hiqlite-store")]
fn remap_dv_recovery_guards(
    transaction: &rusqlite::Transaction<'_>,
    remaps: &[(PathBuf, PathBuf)],
) -> Result<(), StoreError> {
    let failed = |action: &str, error: rusqlite::Error| {
        StoreError::Migration(format!("{action} Dolby Vision recovery guards: {error}"))
    };
    if !restored_table_exists(transaction, "dv_recovery_guards")? {
        return Ok(());
    }
    let guards = transaction
        .prepare(
            "SELECT guard_id, source_path, recovery_path FROM dv_recovery_guards ORDER BY guard_id",
        )
        .and_then(|mut statement| {
            let rows = statement.query_map((), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(|error| failed("reading restored", error))?;
    for (guard_id, source, recovery) in guards {
        let (new_source, new_recovery) =
            (remap_path(&source, remaps)?, remap_path(&recovery, remaps)?);
        if (&new_source, &new_recovery) != (&source, &recovery) {
            transaction
                .execute(
                    "UPDATE dv_recovery_guards SET source_path=?1, recovery_path=?2
                      WHERE guard_id=?3",
                    rusqlite::params![new_source, new_recovery, guard_id],
                )
                .map_err(|error| failed("remapping", error))?;
        }
    }
    Ok(())
}

/// These name films that have no row any more: only this can bring them back
/// from a working directory under the new mount.
///
/// Two of them can come to have one path. They are one then: a path and a file
/// id name one working directory. As one may also get the old path of another,
/// all are taken out before any is written.
#[cfg(feature = "hiqlite-store")]
fn remap_dv_lost_conversions(
    transaction: &rusqlite::Transaction<'_>,
    remaps: &[(PathBuf, PathBuf)],
) -> Result<(), StoreError> {
    #[derive(Default)]
    struct Lost {
        library_id: Option<i64>,
        folders: Option<Vec<String>>,
        problem: Option<String>,
    }

    let failed = |action: &str, error: String| {
        StoreError::Migration(format!("{action} lost Dolby Vision conversions: {error}"))
    };
    if !restored_table_exists(transaction, "dv_lost_conversions")? {
        return Ok(());
    }
    let records = transaction
        .prepare(
            "SELECT file_id, source_path, library_id, library_paths, problem
               FROM dv_lost_conversions ORDER BY file_id, source_path",
        )
        .and_then(|mut statement| {
            let rows = statement.query_map((), |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(|error| failed("reading restored", error.to_string()))?;
    let mut remapped = std::collections::BTreeMap::<(i64, String), Lost>::new();
    for (file_id, source, library_id, folders, problem) in records {
        let lost = remapped
            .entry((file_id, remap_path(&source, remaps)?))
            .or_default();
        lost.library_id = lost.library_id.or(library_id);
        lost.problem = lost.problem.take().or(problem);
        if let Some(folders) = folders {
            let folders: Vec<String> = serde_json::from_str(&folders)
                .map_err(|error| failed("decoding", error.to_string()))?;
            let known = lost.folders.get_or_insert_default();
            for folder in folders {
                let folder = remap_path(&folder, remaps)?;
                if !known.contains(&folder) {
                    known.push(folder);
                }
            }
        }
    }
    transaction
        .execute("DELETE FROM dv_lost_conversions", ())
        .map_err(|error| failed("remapping", error.to_string()))?;
    for ((file_id, source), lost) in remapped {
        let folders = lost
            .folders
            .map(|folders| serde_json::to_string(&folders))
            .transpose()
            .map_err(|error| failed("encoding", error.to_string()))?;
        transaction
            .execute(
                "INSERT INTO dv_lost_conversions
                        (file_id, source_path, library_id, library_paths, problem)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![file_id, source, lost.library_id, folders, lost.problem],
            )
            .map_err(|error| failed("remapping", error.to_string()))?;
    }
    Ok(())
}

#[cfg(feature = "hiqlite-store")]
fn restored_table_exists(
    transaction: &rusqlite::Transaction<'_>,
    table: &str,
) -> Result<bool, StoreError> {
    transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            [table],
            |row| row.get(0),
        )
        .map_err(|error| StoreError::Migration(format!("checking restored {table}: {error}")))
}

#[cfg(feature = "hiqlite-store")]
fn remap_path(value: &str, remaps: &[(PathBuf, PathBuf)]) -> Result<String, StoreError> {
    let path = Path::new(value);
    for (from, to) in remaps {
        if !from.is_absolute() || !to.is_absolute() {
            return Err(StoreError::Migration(
                "restore remap endpoints must be absolute paths".to_owned(),
            ));
        }
        if path == from || path.starts_with(from) {
            let suffix = path.strip_prefix(from).map_err(|error| {
                StoreError::Migration(format!("applying restore remap: {error}"))
            })?;
            return Ok(to.join(suffix).to_string_lossy().into_owned());
        }
    }
    Ok(value.to_owned())
}

#[cfg(feature = "hiqlite-store")]
fn snapshot_sqlite_file(source: &Path, target: &Path) -> Result<(), StoreError> {
    let parent = target.parent().expect("SQLite snapshot target has parent");
    std::fs::create_dir_all(parent).map_err(|error| migration_io("creating", parent, error))?;
    let source_connection = Connection::open_with_flags(
        source,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| {
        StoreError::Migration(format!(
            "opening node-local SQLite {}: {error}",
            source.display()
        ))
    })?;
    create_private_file(target)?;
    let mut target_connection = Connection::open(target).map_err(|error| {
        StoreError::Migration(format!(
            "opening node-local snapshot {}: {error}",
            target.display()
        ))
    })?;
    {
        let backup = Backup::new(&source_connection, &mut target_connection).map_err(|error| {
            StoreError::Migration(format!("starting node-local SQLite snapshot: {error}"))
        })?;
        backup
            .run_to_completion(256, Duration::from_millis(10), None)
            .map_err(|error| {
                StoreError::Migration(format!("copying node-local SQLite snapshot: {error}"))
            })?;
    }
    drop(target_connection);
    crate::storage::durability::sync_regular(target)
        .map_err(|error| migration_io("syncing", target, error))
}

#[cfg(feature = "hiqlite-store")]
async fn open_active_store(
    config: &Config,
    daemon_lock: File,
    observer: Option<&dyn StartupClockObserver>,
    listeners: Option<StartupListeners>,
) -> Result<SelectedStore, StoreError> {
    open_active_store_with_key(config, daemon_lock, None, observer, listeners).await
}

#[cfg(feature = "hiqlite-store")]
async fn open_active_store_with_key(
    config: &Config,
    daemon_lock: File,
    credential_key: Option<Arc<CredentialKey>>,
    observer: Option<&dyn StartupClockObserver>,
    listeners: Option<StartupListeners>,
) -> Result<SelectedStore, StoreError> {
    let active = config.storage.data_dir.join(HIQLITE_ACTIVE_DIRNAME);
    require_real_directory(&active)?;
    let mut marker = read_activation_marker(&active)?;
    let mut local_membership = read_local_membership(&config.storage.data_dir)?;
    // A runtime promotion fsyncs membership.json before activation.json. If
    // power fails between them, the voter record is the durable proof that a
    // live process already observed its committed vote; finish the second
    // half before enforcing the ordinary exact-match rule.
    if local_membership
        .as_ref()
        .is_some_and(|membership| membership.role == ClusterRole::Voter)
        && marker.admitted_role == Some(ClusterRole::Learner)
    {
        persist_promoted_voter_role(&config.storage.data_dir)?;
        marker = read_activation_marker(&active)?;
        local_membership = read_local_membership(&config.storage.data_dir)?;
    }
    let role = active_store_role(&marker, local_membership.as_ref(), &config.storage.data_dir)?;
    let mut identity = super::initialize_identity(&config.storage.data_dir, &marker.cluster_id)?;
    if let Some(membership) = &local_membership {
        if membership.cluster_id != marker.cluster_id || membership.node_id != identity.node_id {
            return Err(StoreError::Identity(
                "membership.json does not match activation.json and node.id".to_owned(),
            ));
        }
        identity.raft_id = membership.raft_id;
    }
    // Before hiqlite starts: its static `nodes` come from this list.
    if let Some(membership) = local_membership.as_mut() {
        refresh_bootstrap_from_committed(&config.storage.data_dir, &active, membership)?;
    }
    let secrets = read_existing_secrets(&config.storage.data_dir)?;
    let force_loopback = should_force_loopback(config, local_membership.as_ref());
    let cleanup_lock = daemon_lock
        .try_clone()
        .map_err(|error| migration_io("retaining daemon lock", &config.storage.data_dir, error))?;
    let (client, local, mut pending_client) = start_voter(
        config,
        &active,
        &secrets,
        &identity,
        local_membership.as_ref(),
        true,
        Some(cleanup_lock),
        force_loopback,
        true,
        listeners.map(StartupListeners::into_vendor),
    )
    .await?;
    let result = async move {
        let telemetry = active.join("telemetry.db");
        let applied = client
            .local_db_raft_metrics()
            .map_err(|error| StoreError::Database(error.to_string()))?
            .membership_snapshot();
        let actual_voter =
            applied.running && applied.committed && applied.voters.contains(&identity.raft_id);
        let opening_role = if role == ClusterRole::Voter && actual_voter {
            ClusterRole::Voter
        } else {
            ClusterRole::Learner
        };
        let store = open_store_for_role(opening_role, client.clone(), &telemetry).await?;
        if let Err(error) = verify_store_identity(&store, &marker.cluster_id).await {
            drop(store);
            return Err(error);
        }
        // Written here rather than beside the rename so a crash in between still
        // converges: any boot that successfully opens an active target re-asserts
        // it, and this is the only place that can be reached without one.
        // A restored first voter has a key file but no admitted SQL node yet.
        // Keep the supplied activation master for comparison; authoritative
        // census must wait for this exact startup's committed admission.
        let activation_master = credential_key;
        let concrete_store = Arc::new(store);
        let store: Arc<dyn Store> = concrete_store.clone();
        // Membership writes `settings` through its own client; it raises the
        // same floor as the store (E1b, read-your-write).
        let settings_floor = concrete_store.settings_write_floor();
        let replication = status::ReplicationMonitor::replicated(
            client.clone(),
            active.clone(),
            HIQLITE_DATABASE_FILENAME,
        );
        let catalogue = CatalogueReader::replicated(
            Arc::clone(&store),
            concrete_store.clone(),
            replication.metrics_handle(),
            config.cluster.bounded_replica_reads,
            config.cluster.bounded_replica_max_lag_entries,
        );
        let applied = AppliedView::replicated(
            Arc::clone(&store),
            concrete_store.clone(),
            replication.metrics_handle(),
            &client,
        );
        let membership_file = match local_membership.take() {
            Some(mut membership) => {
                if membership.local != local {
                    membership.local = local.clone();
                    for peer in &mut membership.bootstrap {
                        if peer.raft_id == local.raft_id {
                            *peer = local.clone();
                        }
                    }
                    write_local_membership(&config.storage.data_dir, &membership)?;
                }
                membership
            }
            None => {
                let metrics = client.metrics_db().await.map_err(|error| {
                    StoreError::Database(format!("reading initial cluster membership: {error}"))
                })?;
                // A node reaching this branch has no membership record at all, so
                // it is an initial voter: a learner only ever exists because a
                // join wrote one. Version 1 keeps this file readable by the
                // previous release, which is what makes installing this binary
                // reversible for every node that has not been admitted as a
                // learner.
                let membership = LocalMembership {
                    version: local_membership_version(ClusterRole::Voter),
                    cluster_id: identity.cluster_id.clone(),
                    node_id: identity.node_id.clone(),
                    raft_id: identity.raft_id,
                    local: local.clone(),
                    bootstrap: metrics
                        .membership_config
                        .nodes()
                        .map(|(_, node)| ClusterPeer::from(node))
                        .collect(),
                    join_token_digest: None,
                    role: ClusterRole::Voter,
                };
                write_local_membership(&config.storage.data_dir, &membership)?;
                membership
            }
        };
        let credential_key_secret =
            read_secret(&config.cluster.credential_key_path(&config.storage.data_dir))?;
        let membership = MembershipManager::clock_observation(
            client.clone(),
            replication.clone(),
            Arc::clone(&store),
            settings_floor,
            identity.clone(),
            membership_file.local,
            configured_join_url(config)?,
            configured_http_origins(config)?,
            JoinSecrets {
                raft: secrets.raft,
                api: secrets.api,
                credential_key: credential_key_secret,
            },
            load_or_create_activity_signing_key(&config.storage.data_dir)?,
            marker.clone(),
            role,
            config.storage.data_dir.clone(),
        )
        .await
        .map_err(|error| StoreError::Database(error.to_string()))?;
        let (membership, activation_admission) =
            complete_startup_observation(&client, membership, &identity, role, observer).await?;
        if role == ClusterRole::Voter {
            // The owning membership initializer has now completed; install
            // the replicated adjunct under this exact startup admission.
            let admit_next = || {
                activation_admission
                    .revalidate()
                    .map_err(|error| StoreError::Database(error.to_string()))
            };
            concrete_store
                .install_adaptive_playback_authority(Some(&admit_next))
                .await?;
            // A desired voter that booted as a learner cannot migrate until
            // the actual local watch has proved its committed promotion.
            if !actual_voter {
                activation_admission
                    .revalidate()
                    .map_err(|error| StoreError::Database(error.to_string()))?;
                let admit_next = || {
                    activation_admission
                        .revalidate()
                        .map_err(|error| StoreError::Database(error.to_string()))
                };
                drop(
                    HiqliteAuthStore::open_or_migrate_admitted(
                        client.clone(),
                        &telemetry,
                        &admit_next,
                    )
                    .await?,
                );
            }
            activation_admission
                .revalidate()
                .map_err(|error| StoreError::Database(error.to_string()))?;
            client
                .finish_clock_observation()
                .map_err(|error| StoreError::Database(error.to_string()))?;
        }
        let committed_schema = concrete_store.committed_schema_version().await?;
        if marker.replicated_schema_version != committed_schema {
            activation_admission
                .revalidate()
                .map_err(|error| StoreError::Database(error.to_string()))?;
            marker.replicated_schema_version = committed_schema;
            write_activation_marker(&active, &marker)?;
            sync_directory(&active)?;
        }
        activation_admission
            .revalidate()
            .map_err(|error| StoreError::Database(error.to_string()))?;
        ensure_activated_source_record(&config.storage.data_dir, &marker)?;
        // The real membership constructor and clock observation establish
        // the exact admitted SQL identity without publishing a purpose master.
        // Both initial activation and reopen census only after that barrier.
        let credential_key = open_active_credential_key(config, &concrete_store, &identity).await?;
        if activation_master.is_some_and(|expected| {
            expected.sharing_purpose_master_fingerprint()
                != credential_key.sharing_purpose_master_fingerprint()
        }) {
            return Err(crate::sharing::invalid());
        }
        // Last, after every step the startup activation deadline bounds: a
        // snapshot of a large restored image can take longer than that
        // deadline, and its own budget is sized to the image below.
        if read_readdress_record(&config.storage.data_dir)?.is_some() {
            materialize_join_snapshot(&client, &active, &identity.node_id, "sole-voter readdress")
                .await?;
        } else if super::membership::restored_image_lacks_join_snapshot(
            &crate::store::CountedClient::membership(client.clone()),
        )
        .await
        .map_err(|error| {
            StoreError::Database(format!(
                "checking whether the restored image can seed a joining node: {error}"
            ))
        })? {
            // `restore` installs the archive's image beneath a brand-new,
            // empty Raft log, exactly as readdress does, so that log cannot
            // reconstruct the restored rows for a later joiner either. The
            // sole restored voter publishes the covering snapshot here,
            // before this open returns and anything is served, so no join
            // token can be minted against an image the log cannot transfer.
            let sole_member = client
                .metrics_db()
                .await
                .map_err(|error| {
                    StoreError::Database(format!("reading restored voter membership: {error}"))
                })?
                .membership_config
                .nodes()
                .count()
                == 1;
            if sole_member {
                materialize_join_snapshot(&client, &active, &identity.node_id, "restore").await?;
            } else {
                tracing::warn!(
                    node_id = %identity.node_id,
                    "this restored cluster admitted members before its leader published a \
                     snapshot covering the restored image; those members may hold an empty \
                     database. Joins are refused until a snapshot exists: run `plurxd cluster \
                     backup` against the leader, then replace each affected member"
                );
            }
        }
        Ok(SelectedStore {
            store,
            identity,
            credential_key,
            backend: SelectedBackend::Replicated,
            membership,
            replication,
            catalogue,
            applied,
            local_client: Some(client),
            source_schema_startup_consumed: false,
            resource_custody_startup_consumed: false,
            _daemon_lock: daemon_lock,
        })
    }
    .await;
    if let Some(pending) = pending_client.as_mut() {
        if result.is_ok() {
            pending.handoff();
        } else {
            pending.drain_now().await;
        }
    }
    result
}

/// Complete a sole voter whose state machine predates its Raft log with a
/// transferable state-machine image.
///
/// Readdress and restore both install an existing SQLite image beneath a
/// brand-new Raft log. That log cannot reconstruct the pre-existing rows for
/// a later joiner: OpenRaft replicates a joiner from the first entry it still
/// holds and sends a snapshot only once that entry is purged. So the open
/// waits until a snapshot at or past the current applied index is published
/// *and* the log beneath it is purged, which is the point at which a joiner
/// starting from nothing is sent the image. A crash after publication is
/// idempotent: the next boot observes both and finishes without rebuilding.
///
/// Building that snapshot copies the whole image, and may first wait for
/// disk space, so the generic 45 s health budget does not bound it (a slow
/// build would fail every boot, and every restart would trigger another).
/// The build ends on its own outcome: a failed build is reported at once, and
/// a completed one gets [`SNAPSHOT_CATCHUP_GRACE`] for publication and purge.
/// [`join_snapshot_budget`] is only the backstop for a build that never
/// reports, sized to the image. Progress is logged every ten seconds.
#[cfg(feature = "hiqlite-store")]
async fn materialize_join_snapshot(
    client: &Client,
    active: &Path,
    node_id: &str,
    cause: &'static str,
) -> Result<(), StoreError> {
    let initial = client.metrics_db().await.map_err(|error| {
        StoreError::Database(format!(
            "reading voter progress before the {cause} snapshot: {error}"
        ))
    })?;
    let target = initial.last_applied.as_ref().map_or(0, |log| log.index);
    let transferable = |purged: bool, snapshot: Option<u64>, target: u64| {
        purged && snapshot.is_some_and(|snapshot| snapshot >= target)
    };
    if transferable(
        initial.purged.is_some(),
        initial.snapshot.as_ref().map(|log| log.index),
        target,
    ) {
        return Ok(());
    }
    let image = active
        .join("state_machine")
        .join("db")
        .join(HIQLITE_DATABASE_FILENAME);
    let image_bytes = std::fs::metadata(&image).map_or(0, |metadata| metadata.len());
    let builds = client.local_db_snapshot_metrics().map_err(|error| {
        StoreError::Database(format!("reading snapshot build metrics: {error}"))
    })?;
    let before = builds.snapshot();
    let started = tokio::time::Instant::now();
    let backstop = started + join_snapshot_budget(image_bytes);
    let target = client.trigger_db_snapshot().await.map_err(|error| {
        StoreError::Database(format!(
            "anchoring and triggering the {cause} snapshot for node {node_id}: {error}"
        ))
    })?;
    tracing::info!(
        node_id,
        snapshot_index = target,
        image_bytes,
        cause,
        "building the state-machine snapshot a joining node needs; readiness waits for it"
    );
    let mut built_at = None;
    let mut next_log = started + Duration::from_secs(10);
    loop {
        let metrics = client.metrics_db().await.map_err(|error| {
            StoreError::Database(format!(
                "reading {cause} snapshot progress for node {node_id}: {error}"
            ))
        })?;
        if transferable(
            metrics.purged.is_some(),
            metrics.snapshot.as_ref().map(|log| log.index),
            target,
        ) {
            tracing::info!(
                node_id,
                snapshot_index = target,
                cause,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "published transferable state-machine snapshot"
            );
            return Ok(());
        }
        let now = tokio::time::Instant::now();
        let outcome = builds.snapshot();
        if outcome.build_error.count > before.build_error.count {
            return Err(StoreError::Database(format!(
                "voter {node_id} failed to build the state-machine snapshot at index {target} \
                 after {cause} ({image_bytes} byte image)"
            )));
        }
        if built_at.is_none() && outcome.build_ok.count > before.build_ok.count {
            built_at = Some(now);
        }
        let expired = match built_at {
            Some(built_at) => now >= built_at + SNAPSHOT_CATCHUP_GRACE,
            None => now >= backstop,
        };
        if expired {
            return Err(StoreError::Database(format!(
                "voter {node_id} did not publish a transferable state-machine snapshot at index \
                 {target} after {cause} within {:?} ({image_bytes} byte image; build {})",
                started.elapsed(),
                if built_at.is_some() {
                    "completed"
                } else {
                    "never reported"
                },
            )));
        }
        if now >= next_log {
            tracing::info!(
                node_id,
                snapshot_index = target,
                cause,
                image_bytes,
                elapsed_s = started.elapsed().as_secs(),
                built = built_at.is_some(),
                storage_deferrals = outcome
                    .storage_deferrals_total
                    .saturating_sub(before.storage_deferrals_total),
                required_storage_bytes = outcome.required_storage_bytes,
                "still waiting for the transferable state-machine snapshot; readiness waits for it"
            );
            next_log = now + Duration::from_secs(10);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The slowest snapshot copy rate the backstop allows for, below any disk
/// that would hold a voter's image.
#[cfg(feature = "hiqlite-store")]
const JOIN_SNAPSHOT_MIN_COPY_BYTES_PER_SECOND: u64 = 8 * 1024 * 1024;
/// The longest the snapshot builder waits for storage that can fit the build
/// or cannot be measured before attempting it (Hiqlite's
/// `snapshot_storage_deferral`, which Plurx leaves at its default). Storage
/// that cannot fit the build at all (patch 33) defers with no bound, so such
/// a join's build outlives this budget and the backstop below ends the join.
#[cfg(feature = "hiqlite-store")]
const JOIN_SNAPSHOT_STORAGE_DEFERRAL: Duration = Duration::from_secs(600);

/// Backstop for a join snapshot build that never reports an outcome: the
/// storage wait, a copy of the whole image at a slow disk's rate, and the
/// publication grace.
#[cfg(feature = "hiqlite-store")]
fn join_snapshot_budget(image_bytes: u64) -> Duration {
    JOIN_SNAPSHOT_STORAGE_DEFERRAL
        + Duration::from_secs(image_bytes / JOIN_SNAPSHOT_MIN_COPY_BYTES_PER_SECOND)
        + SNAPSHOT_CATCHUP_GRACE
}

/// Resolve the key against the authoritative replicated rows on every reopen.
///
/// The retained SQLite source cannot provide this census after activation: a
/// household may link Trakt later, and a lost or replaced key must refuse at
/// startup rather than surface as an unrelated outbound-sync failure.
#[cfg(feature = "hiqlite-store")]
async fn open_active_credential_key(
    config: &Config,
    store: &HiqliteAuthStore,
    identity: &crate::cluster::ClusterIdentity,
) -> Result<Arc<CredentialKey>, StoreError> {
    use crate::store::SharingPurposeKeyStore;
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| crate::sharing::invalid())?
            .as_millis(),
    )
    .map_err(|_| crate::sharing::invalid())?;
    let claim =
        crate::store::sharing_purpose_keys::begin_replicated_census(store, identity, now).await?;
    store.inspect_sharing_purpose_material().await?;
    let mut census = SealedRowCensus::default();
    for auth in store.list_trakt_auth().await? {
        census.observe_row(&auth.access_token, &auth.refresh_token);
    }
    census.merge(store.sharing_sealed_census().await?);
    for link in store.list_plex_accounts().await? {
        census.observe_envelopes("plex", &[&link.token]);
    }
    let path = config.cluster.credential_key_path(&config.storage.data_dir);
    let key = secrets::open_credential_key(&path, &census)
        .map_err(|error| StoreError::Identity(error.to_string()))?;
    store.verify_sharing_purpose_material(&key).await?;
    crate::store::sharing_purpose_keys::finish_census(store, claim).await?;
    tracing::debug!(
        key_id = %key.id(),
        wrapped_rows = census.sealed_rows(),
        "opened the node-local credential key for the replicated store"
    );
    Ok(Arc::new(key))
}

/// Who the lock file says is holding the data directory.
///
/// This never decides whether to refuse — the advisory lock is the only
/// authority for that, and a recorded id can be stale, truncated, or written
/// by a process that has since died. It exists so a refusal can say which of
/// two very different conditions it actually saw, because they call for
/// opposite responses from whoever reads the message.
#[cfg(feature = "hiqlite-store")]
#[derive(Debug, PartialEq, Eq)]
enum DaemonLockHolder {
    /// The recorded owner is this very process.
    ///
    /// Not a second daemon under any reading: an earlier activation inside
    /// this process still has its lock handle open. In production that is a
    /// leak to fix here; in an in-process test it is the previous activation
    /// not having finished dropping.
    ThisProcess(u32),
    /// A different process. This is the genuine double-start.
    OtherProcess(u32),
    /// The lock file carried no usable owner record — it predates this
    /// bookkeeping, or the holder was interrupted between taking the lock and
    /// recording itself. Treated as another process, because the lock is held
    /// and nothing says it is ours.
    Unidentified,
}

/// How long startup re-attempts the data-directory lock before concluding that
/// another daemon owns it.
///
/// The lock lives exactly as long as the owner's open handle, and closing that
/// handle is the last thing a departing owner does. A container restarted by
/// `Restart=always`, a `systemctl restart`, and an in-process test that
/// re-activates the same directory all hand the incoming owner a predecessor
/// that is still finishing. Refusing on the first `WouldBlock` reported every
/// one of them as "another plurxd process already owns the data directory" —
/// a message that in production means a genuine double-start and is a correct,
/// serious refusal.
///
/// Waiting a bounded window costs nothing on a quiet host, where the first
/// attempt succeeds, and it cannot let a second live daemon through: a running
/// owner holds the lock for its entire lifetime, so it is still holding it when
/// the window expires. The window only converts "not free at this instant" into
/// "not free for five seconds", which is the claim the refusal actually makes.
#[cfg(feature = "hiqlite-store")]
const DAEMON_LOCK_ACQUIRE_WINDOW: Duration = Duration::from_secs(5);

/// Gap between attempts inside [`DAEMON_LOCK_ACQUIRE_WINDOW`].
///
/// Short enough that a predecessor closing its handle is picked up promptly,
/// long enough that the wait is not a spin. There is no OS notification for an
/// advisory lock being released without blocking on it, and blocking would give
/// up the bound this whole path exists to keep.
#[cfg(feature = "hiqlite-store")]
const DAEMON_LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(50);

#[cfg(feature = "hiqlite-store")]
async fn acquire_daemon_lock(data_dir: &Path) -> Result<File, StoreError> {
    acquire_daemon_lock_within(data_dir, DAEMON_LOCK_ACQUIRE_WINDOW).await
}

#[cfg(feature = "hiqlite-store")]
async fn acquire_daemon_lock_within(data_dir: &Path, window: Duration) -> Result<File, StoreError> {
    let path = data_dir.join(DAEMON_LOCK_FILENAME);
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options
        .open(&path)
        .map_err(|error| migration_io("opening", &path, error))?;
    let mut waited = Duration::ZERO;
    loop {
        match file.try_lock() {
            Ok(()) => {
                record_daemon_lock_holder(&mut file, &path);
                return Ok(file);
            }
            Err(std::fs::TryLockError::WouldBlock) if waited < window => {
                // Async, not `thread::sleep`: this runs on the daemon runtime,
                // and the predecessor whose handle we are waiting on may need
                // that same runtime to finish dropping it.
                let step = DAEMON_LOCK_RETRY_INTERVAL.min(window - waited);
                tokio::time::sleep(step).await;
                waited += step;
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(daemon_lock_conflict(
                    data_dir,
                    &read_daemon_lock_holder(&path),
                    waited,
                ));
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(migration_io("locking", &path, error));
            }
        }
    }
}

/// Record this process as the owner, so a later contender's refusal can name
/// it. Written under the lock we just took, so no two writers race here.
///
/// Best effort on purpose. The record only ever improves somebody else's error
/// message, and the lock — which is the thing that actually protects the data
/// directory — is already held by the time this runs. Refusing startup because
/// a seven-byte cosmetic write failed would trade a working server for a nicer
/// diagnostic; a contender falls back to
/// [`DaemonLockHolder::Unidentified`] instead.
#[cfg(feature = "hiqlite-store")]
fn record_daemon_lock_holder(file: &mut File, path: &Path) {
    if let Err(error) = file
        .set_len(0)
        .and_then(|()| file.rewind())
        .and_then(|_| writeln!(file, "{}", std::process::id()))
        .and_then(|()| file.flush())
    {
        tracing::debug!(
            path = %path.display(),
            %error,
            "could not record this process as the data-directory lock owner"
        );
    }
}

/// Read the recorded owner without taking the lock. Every failure is
/// [`DaemonLockHolder::Unidentified`]: this only ever improves a message, so a
/// missing or malformed record must not turn into a startup error of its own.
#[cfg(feature = "hiqlite-store")]
fn read_daemon_lock_holder(path: &Path) -> DaemonLockHolder {
    match std::fs::read_to_string(path)
        .ok()
        .and_then(|recorded| recorded.trim().parse::<u32>().ok())
    {
        Some(pid) if pid == std::process::id() => DaemonLockHolder::ThisProcess(pid),
        Some(pid) => DaemonLockHolder::OtherProcess(pid),
        None => DaemonLockHolder::Unidentified,
    }
}

/// Describe a lock that stayed held for the whole acquire window.
///
/// The two conditions are not variants of one complaint. Another live process
/// means the operator started a second daemon on one data directory and must
/// stop one of them; this process means our own handle leaked and no operator
/// action would help. Printing the first text for the second condition sends
/// whoever reads it looking for a process that does not exist.
#[cfg(feature = "hiqlite-store")]
fn daemon_lock_conflict(
    data_dir: &Path,
    holder: &DaemonLockHolder,
    waited: Duration,
) -> StoreError {
    let data_dir = data_dir.display();
    let waited = waited.as_secs_f32();
    StoreError::Migration(match holder {
        DaemonLockHolder::ThisProcess(pid) => format!(
            "the data directory {data_dir} is still locked inside this plurxd process \
             (pid {pid}) after waiting {waited:.1}s for the previous owner's handle to \
             close. No second plurxd process is involved: an earlier activation in this \
             process never dropped its data-directory lock"
        ),
        DaemonLockHolder::OtherProcess(pid) => format!(
            "another plurxd process already owns the data directory {data_dir} \
             (pid {pid}) and still held it after waiting {waited:.1}s"
        ),
        DaemonLockHolder::Unidentified => format!(
            "another plurxd process already owns the data directory {data_dir} \
             (owner pid not recorded) and still held it after waiting {waited:.1}s"
        ),
    })
}

#[cfg(feature = "hiqlite-store")]
async fn verify_store_identity(store: &HiqliteAuthStore, expected: &str) -> Result<(), StoreError> {
    let actual = store.instance_id().await?;
    if actual != expected {
        return Err(StoreError::Identity(format!(
            "active Hiqlite instance.id is {actual}, activation marker expects {expected}"
        )));
    }
    Ok(())
}

#[cfg(feature = "hiqlite-store")]
struct ClusterSecrets {
    raft: String,
    api: String,
}

#[cfg(feature = "hiqlite-store")]
fn load_or_create_secrets(data_dir: &Path) -> Result<ClusterSecrets, StoreError> {
    Ok(ClusterSecrets {
        raft: load_or_create_secret(data_dir, RAFT_SECRET_FILENAME)?,
        api: load_or_create_secret(data_dir, API_SECRET_FILENAME)?,
    })
}

/// The role a boot resumes from this data directory's durable record.
///
/// It decides two things and no others: whether Hiqlite is told not to promote
/// this node, and what committed state startup waits for. Everything a running
/// daemon decides about leadership or singleton work is re-derived from live
/// committed membership instead, because a learner can be promoted while the
/// process runs. A directory with no record at all is an initial voter.
#[cfg(feature = "hiqlite-store")]
fn boot_cluster_role(local_membership: Option<&LocalMembership>) -> ClusterRole {
    local_membership
        .map(|membership| membership.role)
        .unwrap_or_default()
}

/// Resolve an active store's boot role without granting authority from a
/// missing joined-node record.
#[cfg(feature = "hiqlite-store")]
fn active_store_role(
    marker: &ActivationMarker,
    local_membership: Option<&LocalMembership>,
    data_dir: &Path,
) -> Result<ClusterRole, StoreError> {
    match local_membership {
        Some(membership)
            if marker
                .admitted_role
                .is_some_and(|admitted_role| admitted_role != membership.role) =>
        {
            Err(StoreError::Identity(
                "membership.json role does not match activation.json admitted role".to_owned(),
            ))
        }
        Some(membership) => Ok(membership.role),
        None if marker.admitted_role.is_some() => Err(StoreError::Identity(format!(
            "activation.json records this joined node's admitted role but {} is missing; restore \
             the durable membership record before startup rather than guessing that this node may vote",
            data_dir.join(LOCAL_MEMBERSHIP_FILENAME).display()
        ))),
        // Markers written before role-aware joins describe only the original
        // one-voter activation. Preserve that upgrade path.
        None => Ok(ClusterRole::Voter),
    }
}

/// Open the replicated store the way this node's role is allowed to.
///
/// Replicated schema migration is voter work. A learner opens the store and
/// refuses a version it does not implement, but never advances one: a
/// migration is a cluster-wide state change, and a node that carries no vote
/// has no business proposing one. It also cannot help — a learner is by
/// construction the node most likely to be behind, so the version it would
/// migrate *to* is the one it happens to ship rather than the one the cluster
/// agreed on.
///
/// A named function rather than a `match` inline in the boot path, because
/// this is the whole of "a learner never proposes a schema migration" and the
/// boot path around it needs a real cluster, a real join, and a real data
/// directory to reach.
#[cfg(feature = "hiqlite-store")]
async fn open_store_for_role(
    role: ClusterRole,
    client: Client,
    telemetry: &Path,
) -> Result<HiqliteAuthStore, StoreError> {
    match role {
        ClusterRole::Voter => HiqliteAuthStore::open_or_migrate(client, telemetry).await,
        ClusterRole::Learner => HiqliteAuthStore::open(client, telemetry).await,
    }
}

#[cfg(feature = "hiqlite-store")]
struct PendingStartupClient {
    owned: Option<(Client, File)>,
}

// Cancellation, panic and runtime teardown are not terminal drain evidence.
// Deliberately retain the actual resources if their cleanup owner disappears.
#[cfg(feature = "hiqlite-store")]
struct RetainedStartupResources {
    owned: Option<(Client, File)>,
}

#[cfg(feature = "hiqlite-store")]
impl RetainedStartupResources {
    async fn drain(mut self) {
        let client = &self.owned.as_ref().expect("owned startup resources").0;
        if let Err(error) = client.shutdown_retained_startup().await {
            tracing::error!(%error, "startup cleanup is not terminal; retaining Client and daemon lock");
            return;
        }
        // Only confirmed terminal drainage permits dropping the actual pair.
        self.owned.take();
    }
}

#[cfg(feature = "hiqlite-store")]
impl Drop for RetainedStartupResources {
    fn drop(&mut self) {
        if let Some(owned) = self.owned.take() {
            std::mem::forget(owned);
        }
    }
}

#[cfg(feature = "hiqlite-store")]
impl PendingStartupClient {
    fn new(client: Client, daemon_lock: File) -> Self {
        Self {
            owned: Some((client, daemon_lock)),
        }
    }

    fn handoff(&mut self) {
        self.owned.take();
    }

    /// A handled post-start error is a live runtime, so the drain can be
    /// awaited here: the caller returns only after the voter's listeners and
    /// storage lock are released, exactly as a pre-K06 `shutdown_voter` did.
    /// `Drop` stays the fallback for cancellation, panic and teardown.
    async fn drain_now(&mut self) {
        if let Some(owned) = self.owned.take() {
            RetainedStartupResources { owned: Some(owned) }
                .drain()
                .await;
        }
    }
}

#[cfg(feature = "hiqlite-store")]
impl Drop for PendingStartupClient {
    fn drop(&mut self) {
        if let Some(owned) = self.owned.take() {
            let retained = RetainedStartupResources { owned: Some(owned) };
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(retained.drain());
            }
            // No entered runtime: retained drops here and preserves the pair.
        }
    }
}

/// The WAL appends "/logs" and "/meta.hql" to this string. Windows treats
/// slashes as invalid characters under a verbatim drive prefix. Use the
/// ordinary drive spelling only if it refers to the same existing directory.
#[cfg(all(windows, feature = "hiqlite-store"))]
fn voter_directory_name(target: &Path) -> Result<String, StoreError> {
    use std::path::{Component, Prefix};

    let raw = target.to_str().ok_or_else(|| {
        StoreError::Migration("Hiqlite needs a Unicode data directory".to_owned())
    })?;
    if let Some(Component::Prefix(prefix)) = target.components().next() {
        if matches!(prefix.kind(), Prefix::VerbatimDisk(_)) {
            let drive_path = raw
                .strip_prefix(r"\\?\")
                .ok_or_else(|| StoreError::Migration("invalid Windows drive prefix".to_owned()))?;
            let resolved = std::fs::canonicalize(drive_path)
                .map_err(|error| migration_io("resolving voter directory", target, error))?;
            if resolved != target {
                return Err(StoreError::Identity(
                    "voter directory changes under Windows path normalization".to_owned(),
                ));
            }
            return Ok(drive_path.to_owned());
        }
    }
    Ok(raw.to_owned())
}

#[cfg(feature = "hiqlite-store")]
#[allow(clippy::too_many_arguments)]
async fn start_voter(
    config: &Config,
    target: &Path,
    secrets: &ClusterSecrets,
    identity: &super::ClusterIdentity,
    local_membership: Option<&LocalMembership>,
    active_transport: bool,
    cleanup_lock: Option<File>,
    force_loopback: bool,
    observation_only: bool,
    listeners: Option<hiqlite::NodeListeners>,
) -> Result<(Client, ClusterPeer, Option<PendingStartupClient>), StoreError> {
    let raft_bind = if force_loopback {
        local_client_address(config.cluster.raft_bind)
    } else {
        config.cluster.raft_bind
    };
    let api_bind = if force_loopback {
        local_client_address(config.cluster.api_bind)
    } else {
        config.cluster.api_bind
    };
    validate_cluster_listener("raft", raft_bind, active_transport)?;
    validate_cluster_listener("cluster API", api_bind, active_transport)?;

    let role = boot_cluster_role(local_membership);
    let local = match local_membership {
        Some(membership) => {
            if !local_membership_version_matches_role(membership.version, membership.role)
                || membership.cluster_id != identity.cluster_id
                || membership.node_id != identity.node_id
                || membership.raft_id != identity.raft_id
                || membership.local.raft_id != identity.raft_id
            {
                return Err(StoreError::Identity(
                    "local cluster membership does not match node.id or activation marker"
                        .to_owned(),
                ));
            }
            configured_or_persisted_local_peer(config, membership, force_loopback)?
        }
        None if force_loopback => ClusterPeer {
            raft_id: identity.raft_id,
            raft_address: raft_bind.to_string(),
            api_address: api_bind.to_string(),
        },
        None => configured_local_peer(config, identity.raft_id)?,
    };
    let nodes = hiqlite_roster(
        local_membership.map_or(&[][..], |membership| membership.bootstrap.as_slice()),
        &local,
    )?;

    // A caller that owns its cluster sockets for the config's lifetime (test
    // fixtures) lends them here, so no other socket can take either port
    // before Hiqlite serves on it, nor between voter generations on one
    // config. They are lent only for the exact addresses Hiqlite would bind:
    // the bind IP with this node's roster port. A start on any other address
    // (fresh activation's loopback staging voter of a fixture bound elsewhere)
    // binds as usual.
    let listeners = if let Some(owned) = listeners {
        if stored_peer_port("Raft", &local.raft_address)? != raft_bind.port()
            || stored_peer_port("cluster API", &local.api_address)? != api_bind.port()
        {
            return Err(StoreError::Identity(
                "owned listeners do not match advertised cluster ports".into(),
            ));
        }
        Some(owned)
    } else if config.cluster.listeners.is_owned() {
        let raft_listen = std::net::SocketAddr::new(
            raft_bind.ip(),
            stored_peer_port("Raft", &local.raft_address)?,
        );
        let api_listen = std::net::SocketAddr::new(
            api_bind.ip(),
            stored_peer_port("cluster API", &local.api_address)?,
        );
        config
            .cluster
            .listeners
            .lend(raft_listen, api_listen)
            .map_err(|error| {
                StoreError::Migration(format!("lending the owned cluster listeners: {error}"))
            })?
            .map(|owned| hiqlite::NodeListeners {
                raft: owned.raft,
                api: owned.api,
            })
    } else {
        None
    };
    // The daemon lock guards one data directory, but these ports are host-wide
    // and default to fixed values, so two data directories on one host collide.
    // Without this check the node does not report a bind conflict: it reaches a
    // foreign voter's listener, retries the handshake for the full start
    // timeout, and then blames the migration. Check first and say which port.
    // A dummy probe would queue peers without serving them, so drop it
    // immediately. A caller-owned pair already proves availability.
    if listeners.is_none() {
        for (role, address) in [("raft", raft_bind), ("cluster API", api_bind)] {
            if let Err(error) = std::net::TcpListener::bind(address) {
                return Err(StoreError::Migration(format!(
                    "the {role} port {address} is not available: {error}. Another plurxd on \
                     this host is using it — cluster ports are host-wide, so a second data \
                     directory needs its own raft_bind and api_bind"
                )));
            }
        }
    }
    let node_config = NodeConfig {
        node_id: identity.raft_id,
        nodes,
        listen_addr_api: Cow::Owned(api_bind.ip().to_string()),
        listen_addr_raft: Cow::Owned(raft_bind.ip().to_string()),
        listeners,
        #[cfg(windows)]
        data_dir: Cow::Owned(voter_directory_name(target)?),
        #[cfg(not(windows))]
        data_dir: Cow::Owned(target.to_string_lossy().into_owned()),
        filename_db: Cow::Borrowed(HIQLITE_DATABASE_FILENAME),
        secret_raft: secrets.raft.clone(),
        secret_api: secrets.api.clone(),
        tls_raft: active_transport.then_some(ServerTlsConfig::TlsAutoCertificates),
        tls_api: active_transport.then_some(ServerTlsConfig::TlsAutoCertificates),
        // Defence in depth, not the guard. Hiqlite reads this exactly once, to
        // decide whether this node asks the leader to promote it during
        // startup reconciliation, and never consults it again — in particular
        // `become_member` is a route on every node that never reads its
        // target's hint. It stops a learner from promoting *itself*; it is not
        // what stops one from acting like a voter.
        learner_only: role.is_learner(),
        ..production_hiqlite_defaults(config)
    };
    // Vendor startup, including a join that waits to become a replicated
    // learner and its snapshot catch-up, has its OWN bound: the vendor's join
    // retries and learner wait never give up by themselves (a joiner whose
    // leader is unreachable, or whose admission an enforced clock guard keeps
    // refusing, would otherwise hang silently). It does not spend the
    // membership admission phase, which starts only after the health wait
    // below; the deploy startup budget counts it as its own phase.
    let admission = Arc::new(super::membership::StartupMembershipAdmission::default());
    let vendor_timeout = vendor_start_timeout(
        config.cluster.snapshot_transfer_timeout_secs,
        config.cluster.install_snapshot_timeout_secs,
    );
    // Bridge the pre-Client constructor lifetime with the actual root lease.
    // The original remains here for immediate PendingStartupClient handoff.
    let keepalive: Option<Arc<dyn Send + Sync>> = cleanup_lock
        .as_ref()
        .map(|lock| {
            lock.try_clone()
                .map(|lease| Arc::new(lease) as Arc<dyn Send + Sync>)
                .map_err(|error| {
                    migration_io(
                        "retaining pre-Client daemon lock",
                        &config.storage.data_dir,
                        error,
                    )
                })
        })
        .transpose()?;
    let resources = hiqlite::StartupResources::new(keepalive);
    let vendor_start = async {
        if observation_only {
            hiqlite::start_node_for_clock_observation_with_resources(
                node_config,
                admission.clone(),
                resources,
            )
            .await
        } else {
            hiqlite::start_node_with_membership_admission_and_resources(
                node_config,
                admission.clone(),
                resources,
            )
            .await
        }
    };
    let client = match tokio::time::timeout(vendor_timeout, vendor_start).await {
        Ok(started) => started
            .map_err(|error| StoreError::Database(format!("starting Hiqlite voter: {error}")))?,
        Err(_) => {
            return Err(StoreError::Database(format!(
                "Hiqlite {} did not finish starting (joining the cluster and its snapshot \
                 catch-up) within {vendor_timeout:?}; check that the cluster leader is \
                 reachable and admitting this node",
                if role.is_learner() {
                    "learner"
                } else {
                    "voter"
                }
            )));
        }
    };
    // No await between vendor Client handoff and cancellation-safe ownership.
    // Pre-Client constructor ownership remains the vendor's separate boundary.
    let pending_client = cleanup_lock.map(|lock| PendingStartupClient::new(client.clone(), lock));
    if tokio::time::timeout(HIQLITE_HEALTH_TIMEOUT, client.wait_until_healthy_db())
        .await
        .is_err()
    {
        if pending_client.is_none() {
            let _ = shutdown_voter(&client, active_transport).await;
        }
        return Err(StoreError::Database(format!(
            "Hiqlite voter did not become healthy within {HIQLITE_HEALTH_TIMEOUT:?}"
        )));
    }
    // Committed membership is the gate on startup, and it is the *only* thing
    // stopping a node the cluster has not admitted from running — so what each
    // role waits for has to be exactly what admission means for it. A voter
    // waits for its vote. A learner waits to be a committed member, and must
    // never wait for a promotion it was admitted specifically not to receive.
    let admission_started = tokio::time::Instant::now();
    let admission_deadline = admission_started + MEMBERSHIP_ADMISSION_TIMEOUT;
    loop {
        let watch = client
            .local_db_raft_metrics()
            .map_err(|error| StoreError::Database(format!("reading voter membership: {error}")))?;
        if let Some(error) = watch.core_fatal() {
            return Err(startup_core_died(
                &client,
                active_transport,
                pending_client.is_none(),
                &identity.node_id,
                &error,
            )
            .await);
        }
        let metrics = watch.membership_snapshot();
        let is_voter = metrics.voters.contains(&identity.raft_id);
        let is_member = metrics.members.contains(&identity.raft_id);
        let admitted = match role {
            _ if observation_only => is_member,
            ClusterRole::Voter => is_voter,
            ClusterRole::Learner => is_member,
        };
        if metrics.running && metrics.committed && admitted {
            break;
        }
        if tokio::time::Instant::now() >= admission_deadline {
            if pending_client.is_none() {
                let _ = shutdown_voter(&client, active_transport).await;
            }
            let reason = match (role, is_member) {
                (ClusterRole::Voter, true) => {
                    "is still a learner and was not promoted before the start timeout"
                }
                (ClusterRole::Learner, _) => {
                    "was not admitted to committed membership as a learner before the start \
                     timeout"
                }
                (ClusterRole::Voter, false) => {
                    "is absent from committed membership; it may have been removed"
                }
            };
            return Err(StoreError::Identity(format!(
                "node {} {reason} in cluster {}",
                identity.node_id, identity.cluster_id
            )));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let admission_spent = admission_started.elapsed();
    // Membership admission proves that Raft recognizes this node; it does not
    // prove that the local state machine has installed a snapshot needed to
    // reach the cluster's current database image. Capture one quorum-confirmed
    // watermark and keep Store construction/listener startup behind the
    // target-local applied watch. The deadline allows an abandoned in-flight
    // snapshot RPC to reach its configured soft cancellation point, reconnect,
    // and complete one clean transfer.
    let catchup_timeout = snapshot_catchup_timeout(
        config.cluster.snapshot_transfer_timeout_secs,
        config.cluster.install_snapshot_timeout_secs,
    );
    let catchup_deadline = tokio::time::Instant::now() + catchup_timeout;
    let local_metrics = match client.local_db_raft_metrics() {
        Ok(metrics) => metrics,
        Err(error) => {
            if pending_client.is_none() {
                let _ = shutdown_voter(&client, active_transport).await;
            }
            return Err(StoreError::Database(format!(
                "reading target-local startup progress: {error}"
            )));
        }
    };
    let local_transport = client.local_snapshot_transport_status().ok();
    let mut next_wait_log = tokio::time::Instant::now() + Duration::from_secs(10);
    let catchup_target = loop {
        if startup_wait_log_is_due(&mut next_wait_log) {
            log_startup_transport_wait(
                &identity.node_id,
                identity.raft_id,
                None,
                local_metrics.snapshot().last_applied_index,
                local_transport.as_ref(),
            );
        }
        let watermark = tokio::time::timeout_at(catchup_deadline, client.db_quorum_watermark());
        tokio::pin!(watermark);
        let watermark = loop {
            tokio::select! {
                biased;
                result = &mut watermark => break result,
                () = tokio::time::sleep_until(next_wait_log) => {
                    if let Some(error) = local_metrics.core_fatal() {
                        return Err(startup_core_died(
                            &client,
                            active_transport,
                            pending_client.is_none(),
                            &identity.node_id,
                            &error,
                        )
                        .await);
                    }
                    if startup_wait_log_is_due(&mut next_wait_log) {
                        log_startup_transport_wait(
                            &identity.node_id,
                            identity.raft_id,
                            None,
                            local_metrics.snapshot().last_applied_index,
                            local_transport.as_ref(),
                        );
                    }
                }
            }
        };
        if let Some(error) = local_metrics.core_fatal() {
            return Err(startup_core_died(
                &client,
                active_transport,
                pending_client.is_none(),
                &identity.node_id,
                &error,
            )
            .await);
        }
        match watermark {
            Ok(Ok(watermark)) => break watermark.committed_index,
            Ok(Err(error)) if tokio::time::Instant::now() < catchup_deadline => {
                tracing::debug!(%error, "waiting for startup quorum watermark");
            }
            Ok(Err(error)) => {
                if pending_client.is_none() {
                    let _ = shutdown_voter(&client, active_transport).await;
                }
                return Err(StoreError::Database(format!(
                    "node {} could not obtain a startup quorum watermark within \
                     {catchup_timeout:?}: {error}",
                    identity.node_id
                )));
            }
            Err(_) => {
                if pending_client.is_none() {
                    let _ = shutdown_voter(&client, active_transport).await;
                }
                return Err(StoreError::Database(format!(
                    "node {} could not obtain a startup quorum watermark within \
                     {catchup_timeout:?}: deadline expired",
                    identity.node_id
                )));
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    loop {
        let applied = local_metrics
            .snapshot()
            .last_applied_index
            .unwrap_or_default();
        if applied >= catchup_target {
            break;
        }
        if let Some(error) = local_metrics.core_fatal() {
            return Err(startup_core_died(
                &client,
                active_transport,
                pending_client.is_none(),
                &identity.node_id,
                &error,
            )
            .await);
        }
        if tokio::time::Instant::now() >= catchup_deadline {
            if pending_client.is_none() {
                let _ = shutdown_voter(&client, active_transport).await;
            }
            return Err(StoreError::Database(format!(
                "node {} applied only {applied} of startup quorum watermark {catchup_target} \
                 within {catchup_timeout:?}",
                identity.node_id
            )));
        }
        if startup_wait_log_is_due(&mut next_wait_log) {
            log_startup_transport_wait(
                &identity.node_id,
                identity.raft_id,
                Some(catchup_target),
                Some(applied),
                local_transport.as_ref(),
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if observation_only {
        // Promotion and activation finish the SAME admission phase the loop
        // above began. The snapshot catch-up between them has its own
        // deadline and must not spend this one, so the phase resumes with
        // what the admission loop left of MEMBERSHIP_ADMISSION_TIMEOUT. The
        // deadline is installed once and never replenished.
        let resumed = tokio::time::Instant::now()
            + startup_admission_remaining(MEMBERSHIP_ADMISSION_TIMEOUT, admission_spent);
        if let Err(error) = admission.install_startup_deadline(resumed) {
            if pending_client.is_none() {
                let _ = shutdown_voter(&client, active_transport).await;
            }
            return Err(StoreError::Database(error.to_string()));
        }
    }
    if role.is_learner() {
        tracing::info!(
            node_id = %identity.node_id,
            raft_id = identity.raft_id,
            "started as a committed cluster learner: replicated, non-voting, and ineligible \
             for leader-singleton work"
        );
    }
    Ok((client, local, pending_client))
}

/// What one membership admission phase has left after its committed-member
/// wait. Startup work outside the phase (vendor start, health, catch-up) is
/// never passed in, so it cannot spend the phase.
#[cfg(feature = "hiqlite-store")]
fn startup_admission_remaining(phase: Duration, admission_spent: Duration) -> Duration {
    phase.saturating_sub(admission_spent)
}

/// Audit C7: a database Raft core that quit while startup waits for
/// admission or catch-up never serves again in this process, so startup ends
/// at once with the core's own error, and the supervisor restarts it, rather
/// than waiting out the catch-up deadline behind the fence.
#[cfg(feature = "hiqlite-store")]
async fn startup_core_died(
    client: &Client,
    active_transport: bool,
    owns_shutdown: bool,
    node_id: &str,
    error: &str,
) -> StoreError {
    if owns_shutdown {
        let _ = shutdown_voter(client, active_transport).await;
    }
    StoreError::Database(format!(
        "node {node_id}'s database Raft core stopped during startup: {error}"
    ))
}

#[cfg(feature = "hiqlite-store")]
fn startup_wait_log_is_due(next_wait_log: &mut tokio::time::Instant) -> bool {
    let now = tokio::time::Instant::now();
    if now < *next_wait_log {
        return false;
    }
    *next_wait_log = now + Duration::from_secs(10);
    true
}

#[cfg(feature = "hiqlite-store")]
fn log_startup_transport_wait(
    node_id: &str,
    raft_id: u64,
    startup_target: Option<u64>,
    local_applied_index: Option<u64>,
    transport: Option<&LocalSnapshotTransportStatus>,
) {
    let observation = transport
        .map(LocalSnapshotTransportStatus::snapshot)
        .and_then(|snapshot| {
            snapshot
                .observations
                .into_iter()
                .filter(|observation| observation.raft_group == "sqlite")
                .min_by_key(|observation| observation.sample_age_ms)
        });
    tracing::info!(
        node_id,
        raft_id,
        startup_target,
        local_applied_index,
        observing_node_id = observation
            .as_ref()
            .map(|observation| observation.observing_node_id),
        peer_node_id = observation
            .as_ref()
            .map(|observation| observation.peer_node_id),
        snapshot_id = observation
            .as_ref()
            .and_then(|observation| observation.snapshot_id.as_deref()),
        phase = ?observation.as_ref().map(|observation| observation.phase),
        attempted_offset = observation
            .as_ref()
            .and_then(|observation| observation.attempted_offset),
        acknowledged_offset = observation
            .as_ref()
            .and_then(|observation| observation.acknowledged_offset),
        locally_received_bytes = observation
            .as_ref()
            .and_then(|observation| observation.locally_received_bytes),
        sample_age_ms = observation
            .as_ref()
            .map(|observation| observation.sample_age_ms),
        "waiting for cluster startup catch-up"
    );
}

#[cfg(all(test, feature = "hiqlite-store"))]
mod startup_wait_logging_tests;

/// The Raft, WAL, and read-pool settings every plurx voter runs with.
///
/// Public because the separate-process cluster harness launches voters of its
/// own: with its own copy of this block, a measurement run could report
/// numbers for a configuration production never runs — and a read-pool
/// comparison in particular would silently measure Hiqlite's default pool at
/// every size. One builder, one set of safety defaults.
#[cfg(feature = "hiqlite-store")]
pub fn production_hiqlite_defaults_with_read_pool(read_pool_size: usize) -> NodeConfig {
    let mut raft_config = NodeConfig::default_raft_config(10_000);
    raft_config.heartbeat_interval = HIQLITE_HEARTBEAT_INTERVAL_MS;
    raft_config.election_timeout_min = HIQLITE_ELECTION_TIMEOUT_MIN_MS;
    raft_config.election_timeout_max = HIQLITE_ELECTION_TIMEOUT_MAX_MS;
    raft_config.install_snapshot_timeout =
        install_snapshot_timeout_ms(DEFAULT_INSTALL_SNAPSHOT_TIMEOUT_SECS);
    NodeConfig {
        health_check_delay_secs: 0,
        wal_size: HIQLITE_WAL_SIZE_BYTES,
        read_pool_size,
        snapshot_chunk_timeout: snapshot_timeout_duration(DEFAULT_SNAPSHOT_CHUNK_TIMEOUT_SECS),
        snapshot_transfer_timeout: snapshot_timeout_duration(
            DEFAULT_SNAPSHOT_TRANSFER_TIMEOUT_SECS,
        ),
        // Vendor patch 27: one applied-mark revision per applied-view table
        // and per table a sharing monitor waits on.
        applied_mark_tables: crate::store::applied_mark_tables()
            .map(Cow::Borrowed)
            .collect(),
        applied_mark_deletes_only: crate::store::APPLIED_MARK_DELETES_ONLY
            .iter()
            .map(|table| Cow::Borrowed(*table))
            .collect(),
        // Vendor patch 45: the replica content check reads every node's
        // database at the entry that inserts here.
        applied_cut_table: Some(Cow::Borrowed(
            super::membership::replica_checks::REPLICA_CHECK_TABLE,
        )),
        // Snapshot frequency, disaster-recovery retention, and WAL sync retain
        // Hiqlite's established values. The heartbeat/election window above
        // admits measured durable recovery responses; the snapshot transfer
        // deadline remains separately widened for production-sized databases.
        raft_config,
        ..Default::default()
    }
}

#[cfg(feature = "hiqlite-store")]
fn install_snapshot_timeout_ms(seconds: u64) -> u64 {
    seconds
        .checked_mul(1_000)
        .expect("validated snapshot timeout seconds must fit milliseconds")
}

/// Vendor startup's own phase: one membership admission (the leader admitting
/// the join, which an enforced clock guard may delay) plus one snapshot
/// catch-up (the learner wait that follows). Separate from, and never spent
/// by, the admission phase that starts after the health wait.
#[cfg(feature = "hiqlite-store")]
fn vendor_start_timeout(transfer_seconds: u64, install_seconds: u64) -> Duration {
    MEMBERSHIP_ADMISSION_TIMEOUT
        .saturating_add(snapshot_catchup_timeout(transfer_seconds, install_seconds))
}

#[cfg(feature = "hiqlite-store")]
fn snapshot_catchup_timeout(transfer_seconds: u64, install_seconds: u64) -> Duration {
    Duration::from_secs(transfer_seconds)
        .saturating_add(Duration::from_secs(install_seconds))
        .saturating_add(SNAPSHOT_CATCHUP_GRACE)
}

#[cfg(feature = "hiqlite-store")]
fn snapshot_timeout_duration(seconds: u64) -> Duration {
    Duration::from_millis(
        seconds
            .checked_mul(1_000)
            .expect("validated snapshot timeout seconds must fit milliseconds"),
    )
}

#[cfg(feature = "hiqlite-store")]
fn production_hiqlite_defaults(config: &Config) -> NodeConfig {
    let mut defaults = production_hiqlite_defaults_with_read_pool(config.cluster.read_pool_size);
    defaults.raft_config.snapshot_policy =
        hiqlite::SnapshotPolicy::LogsSinceLast(config.cluster.logs_until_snapshot);
    defaults.raft_config.install_snapshot_timeout =
        install_snapshot_timeout_ms(config.cluster.install_snapshot_timeout_secs);
    defaults.snapshot_chunk_timeout =
        snapshot_timeout_duration(config.cluster.snapshot_chunk_timeout_secs);
    defaults.snapshot_transfer_timeout =
        snapshot_timeout_duration(config.cluster.snapshot_transfer_timeout_secs);
    defaults
}

/// Hiqlite's static `nodes` for this boot: the recorded bootstrap list with the
/// local peer replaced by its current address.
#[cfg(feature = "hiqlite-store")]
fn hiqlite_roster(bootstrap: &[ClusterPeer], local: &ClusterPeer) -> Result<Vec<Node>, StoreError> {
    let mut nodes = bootstrap.to_vec();
    nodes.retain(|peer| peer.raft_id != local.raft_id);
    nodes.push(local.clone());
    nodes.sort_by_key(|peer| peer.raft_id);
    nodes.dedup_by_key(|peer| peer.raft_id);
    hiqlite_nodes_for_voter(&nodes, local.raft_id)
}

/// Live peers (voters and learners) in the closed state machine's
/// `cluster_nodes`, read the way [`admitted_peer_count`] reads it: read-only,
/// before hiqlite starts. `None` means the committed membership cannot be
/// consulted (no state machine, no table, unreadable, or it does not list
/// `raft_id` as live), and the caller keeps the recorded bootstrap list.
#[cfg(feature = "hiqlite-store")]
fn committed_live_peers(active: &Path, raft_id: u64) -> Option<Vec<ClusterPeer>> {
    let database = active
        .join("state_machine")
        .join("db")
        .join(HIQLITE_DATABASE_FILENAME);
    if !database.is_file() {
        return None;
    }
    let read = || -> Result<Vec<ClusterPeer>, rusqlite::Error> {
        let connection = Connection::open_with_flags(
            &database,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let table_exists = connection.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'cluster_nodes'",
            (),
            |row| row.get::<_, i64>(0),
        )?;
        if table_exists == 0 {
            return Ok(Vec::new());
        }
        let mut statement = connection.prepare(
            "SELECT raft_id, raft_address, api_address FROM cluster_nodes \
             WHERE removed_at IS NULL ORDER BY raft_id",
        )?;
        let rows = statement.query_map((), |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut peers = Vec::new();
        for row in rows {
            let (id, raft_address, api_address) = row?;
            if id > 0 {
                peers.push(ClusterPeer {
                    raft_id: id as u64,
                    raft_address,
                    api_address,
                });
            }
        }
        Ok(peers)
    };
    match read() {
        Ok(peers) if peers.iter().any(|peer| peer.raft_id == raft_id) => Some(peers),
        Ok(_) => None,
        Err(error) => {
            tracing::warn!(
                %error,
                "cannot read committed membership before start; keeping recorded bootstrap peers"
            );
            None
        }
    }
}

/// Replace `membership.bootstrap` with the committed live peer set and
/// persist it when it changed. Hiqlite copies `nodes` into its split-brain
/// check at start, so this must run before the node starts; `membership.json`
/// records the join-time list and is never otherwise refreshed, so ids removed
/// since then would warn forever. Returns whether the file was rewritten.
#[cfg(feature = "hiqlite-store")]
fn refresh_bootstrap_from_committed(
    data_dir: &Path,
    active: &Path,
    membership: &mut LocalMembership,
) -> Result<bool, StoreError> {
    let Some(committed) = committed_live_peers(active, membership.raft_id) else {
        return Ok(false);
    };
    let own = membership
        .bootstrap
        .iter()
        .find(|peer| peer.raft_id == membership.raft_id)
        .cloned()
        .unwrap_or_else(|| membership.local.clone());
    let mut bootstrap: Vec<ClusterPeer> = committed
        .into_iter()
        .filter(|peer| peer.raft_id != membership.raft_id)
        .collect();
    bootstrap.push(own);
    bootstrap.sort_by_key(|peer| peer.raft_id);
    if bootstrap == membership.bootstrap {
        return Ok(false);
    }
    membership.bootstrap = bootstrap;
    write_local_membership(data_dir, membership)?;
    Ok(true)
}

/// Build Hiqlite's connection roster without treating durable Raft ids as
/// vector positions.
#[cfg(feature = "hiqlite-store")]
fn hiqlite_nodes_for_voter(
    peers: &[ClusterPeer],
    local_raft_id: u64,
) -> Result<Vec<Node>, StoreError> {
    if !peers.iter().any(|peer| peer.raft_id == local_raft_id) {
        return Err(StoreError::Identity(format!(
            "local Raft id {local_raft_id} is absent from the configured peer list"
        )));
    }

    let mut ids = BTreeSet::new();
    if let Some(duplicate) = peers.iter().find(|peer| !ids.insert(peer.raft_id)) {
        return Err(StoreError::Identity(format!(
            "configured peer list contains duplicate Raft id {}",
            duplicate.raft_id
        )));
    }

    Ok(peers.iter().map(Node::from).collect())
}

#[cfg(feature = "hiqlite-store")]
fn should_force_loopback(config: &Config, membership: Option<&LocalMembership>) -> bool {
    if !config.cluster.advertise_host.trim().is_empty() {
        return false;
    }
    membership.is_none_or(|membership| membership.local.is_loopback())
}

#[cfg(feature = "hiqlite-store")]
fn configured_or_persisted_local_peer(
    config: &Config,
    membership: &LocalMembership,
    force_loopback: bool,
) -> Result<ClusterPeer, StoreError> {
    if force_loopback {
        return if membership.local.is_loopback() {
            Ok(ClusterPeer {
                raft_id: membership.raft_id,
                raft_address: local_client_address(config.cluster.raft_bind).to_string(),
                api_address: local_client_address(config.cluster.api_bind).to_string(),
            })
        } else {
            // Fresh activation can bind its temporary staging listener on
            // loopback while committing the explicitly advertised address.
            Ok(membership.local.clone())
        };
    }

    if membership.local.is_loopback() {
        // Setting advertise_host is the explicit opt-in that opens an existing
        // one-voter install to peers. The readdress path replaces its persisted
        // loopback membership before the active voter reaches this function.
        return configured_local_peer(config, membership.raft_id);
    }

    let raft_port = stored_peer_port("Raft", &membership.local.raft_address)?;
    let api_port = stored_peer_port("cluster API", &membership.local.api_address)?;
    if raft_port != config.cluster.raft_bind.port() || api_port != config.cluster.api_bind.port() {
        return Err(StoreError::Migration(format!(
            "cluster listener port drift: membership.json records Raft/API ports \
             {raft_port}/{api_port}, but configuration requests {}/{}; changing a joined \
             voter's ports requires a membership reconfiguration and is refused at startup",
            config.cluster.raft_bind.port(),
            config.cluster.api_bind.port()
        )));
    }

    if config.cluster.advertise_host.trim().is_empty() {
        return Ok(membership.local.clone());
    }
    let configured = configured_local_peer(config, membership.raft_id)?;
    if configured != membership.local {
        return Err(StoreError::Migration(
            "cluster.advertise_host differs from membership.json; changing a joined voter's \
             advertised address requires a membership reconfiguration and is refused at startup"
                .to_owned(),
        ));
    }
    Ok(configured)
}

#[cfg(feature = "hiqlite-store")]
fn stored_peer_port(role: &str, address: &str) -> Result<u16, StoreError> {
    let port = if let Some(rest) = address.strip_prefix('[') {
        rest.rsplit_once("]:").map(|(_, port)| port)
    } else {
        address.rsplit_once(':').map(|(_, port)| port)
    };
    port.and_then(|port| port.parse().ok()).ok_or_else(|| {
        StoreError::Migration(format!(
            "membership.json contains an invalid {role} address; refusing to guess a listener port"
        ))
    })
}

#[cfg(feature = "hiqlite-store")]
async fn shutdown_voter(client: &Client, active_transport: bool) -> Result<(), StoreError> {
    if client.has_retained_startup_resources() {
        return client.shutdown_retained_startup().await.map_err(|error| {
            StoreError::Database(format!("draining staged Hiqlite voter: {error}"))
        });
    }
    const TLS_SHUTDOWN_ASSERTION: &str =
        "The global Hiqlite shutdown handler to always listen: SendError { .. }";

    if !active_transport {
        return client
            .shutdown()
            .await
            .map_err(|error| StoreError::Database(format!("stopping Hiqlite voter: {error}")));
    }

    // The assertion is caught below, but Rust's default panic hook would still
    // print a frightening backtrace during an otherwise clean daemon stop.
    // Serialize the short process-global hook swap and suppress only the exact
    // upstream assertion; every unrelated panic still reaches the prior hook.
    static PANIC_HOOK_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> =
        std::sync::OnceLock::new();
    let _hook_guard = PANIC_HOOK_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    let previous_hook = Arc::new(std::panic::take_hook());
    let delegated_hook = Arc::clone(&previous_hook);
    std::panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str));
        if message == Some(TLS_SHUTDOWN_ASSERTION) {
            return;
        }
        delegated_hook(info);
    }));

    let owned = client.clone();
    let outcome = tokio::spawn(async move { owned.shutdown().await }).await;
    drop(std::panic::take_hook());
    let previous_hook = match Arc::try_unwrap(previous_hook) {
        Ok(hook) => hook,
        Err(_) => unreachable!("serialized panic-hook owner"),
    };
    std::panic::set_hook(previous_hook);

    match outcome {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(StoreError::Database(format!(
            "stopping TLS Hiqlite voter: {error}"
        ))),
        Err(join_error) if join_error.is_panic() => {
            let payload = join_error.into_panic();
            let message = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("non-string panic");
            if message == TLS_SHUTDOWN_ASSERTION {
                // In 0.14 this exact assertion is after Raft shutdown, WAL
                // drain, SQL-writer drain, and client-stream shutdown. TLS
                // listeners own no receiver, so only their final notification
                // is missing; runtime teardown closes those listener tasks.
                tracing::debug!("contained Hiqlite 0.14 TLS listener shutdown assertion");
                Ok(())
            } else {
                Err(StoreError::Database(format!(
                    "TLS Hiqlite voter panicked during shutdown: {message}"
                )))
            }
        }
        Err(join_error) => Err(StoreError::Database(format!(
            "TLS Hiqlite voter shutdown task failed: {join_error}"
        ))),
    }
}

#[cfg(feature = "hiqlite-store")]
fn validate_cluster_listener(role: &str, bind: SocketAddr, tls: bool) -> Result<(), StoreError> {
    if !tls && !bind.ip().is_loopback() {
        return Err(StoreError::Migration(format!(
            "refusing public cleartext {role} bind {bind}; use the automatic cluster TLS \
             transport or bind the listener to loopback"
        )));
    }
    Ok(())
}

#[cfg(feature = "hiqlite-store")]
fn configured_local_peer(config: &Config, raft_id: u64) -> Result<ClusterPeer, StoreError> {
    let host = configured_advertise_host(config)?;
    Ok(ClusterPeer {
        raft_id,
        raft_address: host_port(&host, config.cluster.raft_bind.port()),
        api_address: host_port(&host, config.cluster.api_bind.port()),
    })
}

#[cfg(feature = "hiqlite-store")]
fn configured_advertise_host(config: &Config) -> Result<String, StoreError> {
    let host = if !config.cluster.advertise_host.trim().is_empty() {
        config.cluster.advertise_host.trim().to_owned()
    } else if !config.cluster.api_bind.ip().is_unspecified() {
        config.cluster.api_bind.ip().to_string()
    } else if !config.server.bind.ip().is_unspecified() {
        config.server.bind.ip().to_string()
    } else {
        "127.0.0.1".to_owned()
    };
    if host.contains("//") || host.contains('/') || host.contains(char::is_whitespace) {
        return Err(StoreError::Migration(
            "cluster.advertise_host must be a host or IP address, not a URL".to_owned(),
        ));
    }
    Ok(host)
}

#[cfg(feature = "hiqlite-store")]
fn configured_join_url(config: &Config) -> Result<String, StoreError> {
    let configured = config.cluster.join_url.trim().trim_end_matches('/');
    if !configured.is_empty() {
        let url = reqwest::Url::parse(configured).map_err(|_| {
            StoreError::Migration("cluster.join_url must be a valid http(s) URL".to_owned())
        })?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(StoreError::Migration(
                "cluster.join_url must be an http(s) URL without credentials, query, or fragment"
                    .to_owned(),
            ));
        }
        return Ok(configured.to_owned());
    }
    Ok(format!(
        "http://{}",
        host_port(
            &configured_advertise_host(config)?,
            config.server.bind.port()
        )
    ))
}

#[cfg(feature = "hiqlite-store")]
fn configured_artwork_url(config: &Config) -> Result<String, StoreError> {
    let configured = config.cluster.artwork_url.trim();
    if !configured.is_empty() {
        return super::membership::normalize_internal_http_base(configured).ok_or_else(|| {
            StoreError::Migration(
                "cluster.artwork_url must be an http(s) origin without credentials or a path"
                    .to_owned(),
            )
        });
    }
    Ok(format!(
        "http://{}",
        host_port(
            &configured_advertise_host(config)?,
            config.server.bind.port()
        )
    ))
}

/// Both HTTP origins this node publishes at startup. HTTPS settings apply
/// only at a restart, so the client origin holds for the whole process.
#[cfg(feature = "hiqlite-store")]
fn configured_http_origins(
    config: &Config,
) -> Result<super::membership::NodeHttpOrigins, StoreError> {
    let client = config
        .published_client_origin(std::env::var(crate::config::https::HTTPS_REDIRECT_PORT_ENV))
        .map_err(|error| StoreError::Migration(error.to_string()))?;
    let advertise_host = config.cluster.advertise_host.trim();
    if client.is_none() && !advertise_host.is_empty() {
        tracing::warn!(
            advertise_host,
            "cluster.advertise_host does not form an http(s) origin, so clients are not told \
             about this node; correct it or set cluster.client_url"
        );
    }
    Ok(super::membership::NodeHttpOrigins {
        artwork: configured_artwork_url(config)?,
        client,
    })
}

#[cfg(feature = "hiqlite-store")]
fn host_port(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

#[cfg(feature = "hiqlite-store")]
async fn abort_incoming(
    client: Client,
    incoming: &Path,
    error: StoreError,
    active_transport: bool,
    mut pending: Option<PendingStartupClient>,
) -> Result<SelectedStore, StoreError> {
    let shutdown = shutdown_voter(&client, active_transport).await.err();
    if shutdown.is_none() {
        if let Some(pending) = pending.as_mut() {
            pending.handoff();
        }
    }
    drop(client);
    let mut message = error.to_string();
    if let Some(shutdown) = &shutdown {
        message.push_str(&format!(
            "; additionally failed to stop incoming voter: {shutdown}"
        ));
    }
    let error = StoreError::Migration(message);
    if shutdown.is_some() && pending.is_some() {
        // Preserve storage until the retained cleanup owner confirms drainage.
        Err(error)
    } else {
        Err(cleanup_incoming_failure(incoming, error))
    }
}

#[cfg(feature = "hiqlite-store")]
fn cleanup_incoming_failure(incoming: &Path, error: StoreError) -> StoreError {
    let mut message = error.to_string();
    if let Err(cleanup) = remove_abandoned_incoming(
        incoming
            .parent()
            .expect("the incoming directory always has a data-dir parent"),
    ) {
        message.push_str(&format!(
            "; additionally failed to remove incoming target: {cleanup}"
        ));
    }
    StoreError::Migration(message)
}

#[cfg(feature = "hiqlite-store")]
fn activation_failure(data_dir: &Path, error: StoreError) -> StoreError {
    StoreError::Migration(format!(
        "{error}; SQLite source {} remains available; rollback command: plurxd run",
        data_dir.join(SQLITE_FILENAME).display()
    ))
}

#[cfg(feature = "hiqlite-store")]
fn ensure_sqlite_source(data_dir: &Path) -> Result<(), StoreError> {
    let source = data_dir.join(SQLITE_FILENAME);
    if !source.exists() {
        drop(SqliteStore::open(&source)?);
    }
    Ok(())
}

#[cfg(feature = "hiqlite-store")]
fn verify_legacy_ownership(
    backup: &Path,
    identity: &super::ClusterIdentity,
) -> Result<(), StoreError> {
    if identity.node_id == identity.cluster_id {
        return Ok(());
    }
    let connection = open_source(backup)?;
    let count: i64 = connection
        .query_row(
            "SELECT \
                (SELECT COUNT(*) FROM transcode_cache_locations WHERE node_id = ?1) + \
                (SELECT COUNT(*) FROM offline_packages WHERE node_id = ?1)",
            [&identity.cluster_id],
            |row| row.get(0),
        )
        .map_err(|error| {
            StoreError::Migration(format!("checking legacy byte ownership: {error}"))
        })?;
    if count > 0 {
        return Err(StoreError::Identity(format!(
            "node.id {} differs from instance.id {}, but {count} cache or offline row(s) still \
             use instance.id; refusing to strand owned bytes",
            identity.node_id, identity.cluster_id
        )));
    }
    Ok(())
}

#[cfg(feature = "hiqlite-store")]
fn inspect_sqlite_source(path: &Path) -> Result<(i64, String), StoreError> {
    let source = open_source(path)?;
    let schema_version = read_schema_version(&source)?;
    if schema_version > SQLITE_SCHEMA_VERSION {
        return Err(StoreError::Migration(format!(
            "source database schema is v{schema_version}, but this binary only knows \
             v{SQLITE_SCHEMA_VERSION}; refusing clustering import without changing {}",
            path.parent().unwrap_or_else(|| Path::new(".")).display()
        )));
    }
    let cluster_id = read_cluster_id(&source)?;
    Ok((schema_version, cluster_id))
}

// `config.cluster.advertise_host` has no reader while both listeners are
// loopback-only: there is no peer to advertise an address to. M3 reintroduces
// the resolution helper alongside the membership that needs it, rather than
// keeping an unreachable one here.
#[cfg(feature = "hiqlite-store")]
fn local_client_address(bind: SocketAddr) -> SocketAddr {
    let ip = match bind.ip() {
        IpAddr::V4(_) => IpAddr::from([127, 0, 0, 1]),
        IpAddr::V6(_) => IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
    };
    SocketAddr::new(ip, bind.port())
}

#[cfg(feature = "hiqlite-store")]
fn load_or_create_secret(data_dir: &Path, filename: &str) -> Result<String, StoreError> {
    let path = data_dir.join(filename);
    if path_exists(&path)? {
        return read_secret(&path);
    }

    let mut bytes = [0_u8; 32];
    getrandom::getrandom(&mut bytes)
        .map_err(|error| StoreError::Migration(format!("generating {filename}: {error}")))?;
    let secret = hex::encode(bytes);
    let temporary = data_dir.join(format!(".{filename}.{}.tmp", uuid::Uuid::new_v4()));
    write_private_file(&temporary, format!("{secret}\n").as_bytes())?;
    match std::fs::hard_link(&temporary, &path) {
        Ok(()) => sync_directory(data_dir)?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::Unsupported
            ) =>
        {
            publish_secret_with_rename(data_dir, &temporary, &path)?;
        }
        Err(error) => return Err(migration_io("publishing", &path, error)),
    }
    remove_file_if_present(&temporary)?;
    read_secret(&path)
}

#[cfg(feature = "hiqlite-store")]
fn load_or_create_activity_signing_key(data_dir: &Path) -> Result<ActivitySigningKey, StoreError> {
    let seed = load_or_create_secret(data_dir, ACTIVITY_SIGNING_KEY_FILENAME)?;
    ActivitySigningKey::from_seed_hex(&seed)
        .map_err(|error| StoreError::Identity(error.to_string()))
}

#[cfg(feature = "hiqlite-store")]
fn read_existing_secrets(data_dir: &Path) -> Result<ClusterSecrets, StoreError> {
    Ok(ClusterSecrets {
        raft: read_secret(&data_dir.join(RAFT_SECRET_FILENAME))?,
        api: read_secret(&data_dir.join(API_SECRET_FILENAME))?,
    })
}

#[cfg(feature = "hiqlite-store")]
fn publish_secret_with_rename(
    data_dir: &Path,
    temporary: &Path,
    destination: &Path,
) -> Result<(), StoreError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    match options.open(destination) {
        Ok(placeholder) => {
            drop(placeholder);
            std::fs::rename(temporary, destination)
                .map_err(|error| migration_io("publishing", destination, error))?;
            sync_directory(data_dir)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(migration_io("reserving", destination, error)),
    }
}

#[cfg(feature = "hiqlite-store")]
fn read_secret(path: &Path) -> Result<String, StoreError> {
    let raw =
        std::fs::read_to_string(path).map_err(|error| migration_io("reading", path, error))?;
    let secret = raw.trim();
    if secret.len() != 64 || !secret.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(StoreError::Migration(format!(
            "cluster secret {} is malformed",
            path.display()
        )));
    }
    Ok(secret.to_owned())
}

#[cfg(feature = "hiqlite-store")]
fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options
        .open(path)
        .map_err(|error| migration_io("creating", path, error))?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|error| migration_io("writing", path, error))
}

#[cfg(feature = "hiqlite-store")]
fn write_activation_attempt(data_dir: &Path) -> Result<(), StoreError> {
    let migration_dir = data_dir.join(MIGRATION_DIRNAME);
    std::fs::create_dir_all(&migration_dir)
        .map_err(|error| migration_io("creating", &migration_dir, error))?;
    sync_directory(data_dir)?;
    write_atomic_private(
        &migration_dir,
        ACTIVATION_ATTEMPT_FILENAME,
        b"one-voter activation in progress\n",
    )
}

#[cfg(feature = "hiqlite-store")]
fn activation_attempt_path(data_dir: &Path) -> PathBuf {
    data_dir
        .join(MIGRATION_DIRNAME)
        .join(ACTIVATION_ATTEMPT_FILENAME)
}

#[cfg(feature = "hiqlite-store")]
fn remove_activation_attempt(data_dir: &Path) -> Result<(), StoreError> {
    let path = activation_attempt_path(data_dir);
    let existed = path_exists(&path)?;
    remove_file_if_present(&path)?;
    if existed {
        sync_directory(&data_dir.join(MIGRATION_DIRNAME))?;
    }
    Ok(())
}

#[cfg(feature = "hiqlite-store")]
fn write_activation_marker(target: &Path, marker: &ActivationMarker) -> Result<(), StoreError> {
    marker.validate()?;
    let mut bytes = serde_json::to_vec_pretty(marker).map_err(|error| {
        StoreError::Migration(format!("serializing Hiqlite activation marker: {error}"))
    })?;
    bytes.push(b'\n');
    write_atomic_private(target, ACTIVATION_MARKER_FILENAME, &bytes)
}

#[cfg(feature = "hiqlite-store")]
fn read_local_membership(data_dir: &Path) -> Result<Option<LocalMembership>, StoreError> {
    let path = data_dir.join(LOCAL_MEMBERSHIP_FILENAME);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(migration_io("reading", &path, error)),
    };
    let membership: LocalMembership = serde_json::from_slice(&bytes).map_err(|error| {
        StoreError::Identity(format!(
            "decoding local cluster membership {}: {error}",
            path.display()
        ))
    })?;
    // Version 1 is a voter, version 2 names its role. Reading a version 1
    // record is the upgrade path: `role` defaults to voter, which is what
    // every record written before this binary existed described. Anything
    // else — an unknown version, or a version that disagrees with the role
    // beside it — is refused rather than guessed at, because guessing wrong
    // starts a campaigning process on a node the cluster admitted as a
    // learner.
    if !local_membership_version_matches_role(membership.version, membership.role)
        || membership.cluster_id.trim().is_empty()
        || membership.node_id.trim().is_empty()
        || membership.raft_id == 0
    {
        return Err(StoreError::Identity(format!(
            "local cluster membership {} is incomplete",
            path.display()
        )));
    }
    Ok(Some(membership))
}

/// The role this data directory was admitted with.
///
/// For a process that has no Raft membership handle of its own — the
/// maintenance CLI attaches to a running voter as a remote client — this is
/// the only durable statement of what the node is. It is a boot record, not
/// live committed membership, so it may only be used to *refuse*: it can say
/// "this host was admitted as a learner", never "this host is a voter now".
///
/// A missing record has to be read carefully, because the answer this hands
/// back grants cluster-wide job authority. No record at all on a directory
/// that was never clustered is the honest single-node case and answers voter.
/// A missing record *beside an activation marker* is not: the directory is
/// clustered and the one file that says what it was admitted as is gone, so
/// answering "voter" would let a learner whose record was deleted grant itself
/// the cluster's artwork lease. That is refused instead.
#[cfg(feature = "hiqlite-store")]
pub fn local_cluster_role(data_dir: &Path) -> Result<ClusterRole, StoreError> {
    if let Some(membership) = read_local_membership(data_dir)? {
        return Ok(membership.role);
    }
    let marker = data_dir
        .join(HIQLITE_ACTIVE_DIRNAME)
        .join(ACTIVATION_MARKER_FILENAME);
    if path_exists(&marker)? {
        return Err(StoreError::Identity(format!(
            "{} records an activated cluster node but {} is missing, so this host's admitted \
             role cannot be established; restore it before running cluster-wide work here",
            marker.display(),
            data_dir.join(LOCAL_MEMBERSHIP_FILENAME).display()
        )));
    }
    Ok(ClusterRole::default())
}

#[cfg(feature = "hiqlite-store")]
fn write_local_membership(data_dir: &Path, membership: &LocalMembership) -> Result<(), StoreError> {
    let mut bytes = serde_json::to_vec_pretty(membership).map_err(|error| {
        StoreError::Identity(format!("serializing local cluster membership: {error}"))
    })?;
    bytes.push(b'\n');
    write_atomic_private(data_dir, LOCAL_MEMBERSHIP_FILENAME, &bytes)
}

/// Refresh the local receipt only after exact committed Source verification.
#[cfg(feature = "hiqlite-store")]
pub(crate) fn persist_committed_source_schema(
    data_dir: &Path,
    version: i64,
) -> Result<(), StoreError> {
    let active = data_dir.join(HIQLITE_ACTIVE_DIRNAME);
    let mut marker = read_activation_marker(&active)?;
    if marker.replicated_schema_version > version {
        return Err(StoreError::Migration(
            "Source activation marker would regress".to_owned(),
        ));
    }
    if marker.replicated_schema_version != version {
        marker.replicated_schema_version = version;
        write_activation_marker(&active, &marker)?;
        sync_directory(&active)?;
    }
    Ok(())
}

/// Persist the target-local half of a committed learner promotion.
///
/// The caller may invoke this only after local Raft metrics contain this
/// node's vote. membership.json is written and fsynced first; activation.json
/// follows. A crash before the first rename leaves an ordinary learner, while
/// a crash between the two is completed by `open_active_store_with_key`
/// before the normal role-match check. Once both are voter/version 1, the
/// previous release's parser can open the directory again.
#[cfg(feature = "hiqlite-store")]
pub(crate) fn persist_promoted_voter_role(data_dir: &Path) -> Result<(), StoreError> {
    let active = data_dir.join(HIQLITE_ACTIVE_DIRNAME);
    #[cfg(feature = "cluster-validation")]
    if !active.join(ACTIVATION_MARKER_FILENAME).exists() {
        // The separate-process Raft harness constructs MembershipManager
        // directly and deliberately has no daemon activation directory. Its
        // production-file contract is pinned by the migration tests beside
        // this helper; let the harness continue proving live membership.
        return Ok(());
    }
    let mut marker = read_activation_marker(&active)?;
    let mut membership = read_local_membership(data_dir)?.ok_or_else(|| {
        StoreError::Identity(format!(
            "cannot persist promoted voter role because {} is missing",
            data_dir.join(LOCAL_MEMBERSHIP_FILENAME).display()
        ))
    })?;
    if marker.cluster_id != membership.cluster_id {
        return Err(StoreError::Identity(
            "membership.json does not match activation.json during voter promotion".to_owned(),
        ));
    }
    match (membership.role, marker.admitted_role) {
        (ClusterRole::Voter, Some(ClusterRole::Voter)) => return Ok(()),
        (ClusterRole::Learner, Some(ClusterRole::Learner))
        | (ClusterRole::Voter, Some(ClusterRole::Learner)) => {}
        _ => {
            return Err(StoreError::Identity(
                "local cluster role records are not a resumable learner promotion".to_owned(),
            ));
        }
    }

    if membership.role == ClusterRole::Learner {
        membership.role = ClusterRole::Voter;
        membership.version = local_membership_version(ClusterRole::Voter);
        write_local_membership(data_dir, &membership)?;
        sync_directory(data_dir)?;
    }
    marker.admitted_role = Some(ClusterRole::Voter);
    write_activation_marker(&active, &marker)?;
    sync_directory(&active)?;
    sync_directory(data_dir)
}

#[cfg(feature = "hiqlite-store")]
fn write_readdress_record(data_dir: &Path, membership: &LocalMembership) -> Result<(), StoreError> {
    let record = ReaddressRecord {
        version: 1,
        membership: membership.clone(),
    };
    let mut bytes = serde_json::to_vec_pretty(&record).map_err(|error| {
        StoreError::Migration(format!("serializing voter-readdress record: {error}"))
    })?;
    bytes.push(b'\n');
    write_atomic_private(data_dir, HIQLITE_READDRESS_MARKER_FILENAME, &bytes)
}

#[cfg(feature = "hiqlite-store")]
fn read_readdress_record(data_dir: &Path) -> Result<Option<ReaddressRecord>, StoreError> {
    let path = data_dir.join(HIQLITE_READDRESS_MARKER_FILENAME);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(migration_io("reading", &path, error)),
    };
    let record: ReaddressRecord = serde_json::from_slice(&bytes).map_err(|error| {
        StoreError::Migration(format!(
            "decoding voter-readdress record {}: {error}",
            path.display()
        ))
    })?;
    if record.version != 1
        || !local_membership_version_matches_role(record.membership.version, record.membership.role)
        || record.membership.cluster_id.trim().is_empty()
        || record.membership.node_id.trim().is_empty()
        || record.membership.raft_id == 0
    {
        return Err(StoreError::Migration(format!(
            "voter-readdress record {} is incomplete",
            path.display()
        )));
    }
    Ok(Some(record))
}

/// Recover the only non-atomic boundary in the one-voter directory swap.
#[cfg(feature = "hiqlite-store")]
fn recover_interrupted_readdress(data_dir: &Path) -> Result<(), StoreError> {
    let Some(record) = read_readdress_record(data_dir)? else {
        return Ok(());
    };
    let active = data_dir.join(HIQLITE_ACTIVE_DIRNAME);
    let incoming = data_dir.join(HIQLITE_INCOMING_DIRNAME);
    let backup = data_dir.join(HIQLITE_READDRESS_BACKUP_DIRNAME);
    match (path_exists(&active)?, path_exists(&backup)?) {
        // Both renames committed. Publish the matching local record before the
        // replacement target is opened; cleanup waits for successful open.
        (true, true) => write_local_membership(data_dir, &record.membership),
        // The prepared target never replaced the authoritative directory.
        (true, false) => {
            remove_directory_if_present(&incoming)?;
            remove_file_if_present(&data_dir.join(HIQLITE_READDRESS_MARKER_FILENAME))?;
            sync_directory(data_dir)
        }
        // Crash between the two renames: restore the old authoritative target.
        (false, true) => {
            std::fs::rename(&backup, &active)
                .map_err(|error| migration_io("restoring pre-readdress target", &active, error))?;
            remove_directory_if_present(&incoming)?;
            remove_file_if_present(&data_dir.join(HIQLITE_READDRESS_MARKER_FILENAME))?;
            sync_directory(data_dir)
        }
        (false, false) => Err(StoreError::Migration(format!(
            "{} exists but neither the active nor recovery Hiqlite target exists",
            data_dir.join(HIQLITE_READDRESS_MARKER_FILENAME).display()
        ))),
    }
}

#[cfg(feature = "hiqlite-store")]
fn finish_readdress(data_dir: &Path) -> Result<(), StoreError> {
    if read_readdress_record(data_dir)?.is_none() {
        return Ok(());
    }
    remove_directory_if_present(&data_dir.join(HIQLITE_READDRESS_BACKUP_DIRNAME))?;
    remove_file_if_present(&data_dir.join(HIQLITE_READDRESS_MARKER_FILENAME))?;
    sync_directory(data_dir)
}

#[cfg(feature = "hiqlite-store")]
fn remove_directory_if_present(path: &Path) -> Result<(), StoreError> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(migration_io("inspecting", path, error)),
    };
    if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
        return Err(StoreError::Migration(format!(
            "refusing to recursively remove non-directory recovery path {}",
            path.display()
        )));
    }
    std::fs::remove_dir_all(path).map_err(|error| migration_io("removing", path, error))
}

/// Write the already-activated breadcrumb unless it is already correct.
///
/// Fsynced through the same atomic path as the marker: a torn breadcrumb would
/// fail closed on the next boot and demand an operator decision for a directory
/// that is actually fine.
#[cfg(feature = "hiqlite-store")]
fn ensure_activated_source_record(
    data_dir: &Path,
    marker: &ActivationMarker,
) -> Result<(), StoreError> {
    let record = ActivatedSourceRecord {
        cluster_id: marker.cluster_id.clone(),
        source_backup_sha256: marker.source_backup_sha256.clone(),
    };
    if read_activated_source_record(data_dir)?.as_ref() == Some(&record) {
        return Ok(());
    }
    let mut bytes = serde_json::to_vec_pretty(&record).map_err(|error| {
        StoreError::Migration(format!("serializing the activated-source record: {error}"))
    })?;
    bytes.push(b'\n');
    write_atomic_private(data_dir, ACTIVATED_SOURCE_FILENAME, &bytes)
}

/// Read the already-activated breadcrumb; `None` means this directory never has.
///
/// A present but undecodable record is an error rather than a `None`: treating
/// it as absent would re-import the stale source, which is the exact loss the
/// record exists to prevent.
#[cfg(feature = "hiqlite-store")]
fn read_activated_source_record(
    data_dir: &Path,
) -> Result<Option<ActivatedSourceRecord>, StoreError> {
    let path = data_dir.join(ACTIVATED_SOURCE_FILENAME);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(migration_io("reading", &path, error)),
    };
    let record: ActivatedSourceRecord = serde_json::from_slice(&bytes).map_err(|error| {
        StoreError::Migration(format!(
            "decoding the activated-source record {}: {error}. It records that this \
             directory already handed authority to Hiqlite; repair or remove it \
             deliberately rather than letting a re-import discard replicated state",
            path.display()
        ))
    })?;
    Ok(Some(record))
}

#[cfg(feature = "hiqlite-store")]
fn read_activation_marker(target: &Path) -> Result<ActivationMarker, StoreError> {
    let path = target.join(ACTIVATION_MARKER_FILENAME);
    let bytes = std::fs::read(&path).map_err(|error| migration_io("reading", &path, error))?;
    let marker: ActivationMarker = serde_json::from_slice(&bytes).map_err(|error| {
        StoreError::Migration(format!(
            "decoding Hiqlite activation marker {}: {error}",
            path.display()
        ))
    })?;
    marker.validate()?;
    Ok(marker)
}

#[cfg(feature = "hiqlite-store")]
fn write_atomic_private(directory: &Path, filename: &str, bytes: &[u8]) -> Result<(), StoreError> {
    let destination = directory.join(filename);
    let temporary = directory.join(format!(".{filename}.{}.incoming", uuid::Uuid::new_v4()));
    write_private_file(&temporary, bytes)?;
    if let Err(error) = std::fs::rename(&temporary, &destination) {
        let _ = remove_file_if_present(&temporary);
        return Err(migration_io("publishing", &destination, error));
    }
    sync_directory(directory)
}

#[cfg(feature = "hiqlite-store")]
fn path_exists(path: &Path) -> Result<bool, StoreError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(migration_io("inspecting", path, error)),
    }
}

#[cfg(feature = "hiqlite-store")]
fn require_real_directory(path: &Path) -> Result<(), StoreError> {
    let metadata =
        std::fs::symlink_metadata(path).map_err(|error| migration_io("inspecting", path, error))?;
    if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
        return Err(StoreError::Migration(format!(
            "active Hiqlite target {} is not a real directory",
            path.display()
        )));
    }
    Ok(())
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Validate and durably snapshot the legacy SQLite source.
///
/// The daemon will call this only from `plurxd run`, before any listener or
/// background task starts. A future-schema database is refused before any
/// cleanup or backup write. SQLite's online-backup API is used instead of a
/// filesystem copy so committed pages still resident in `plurx.db-wal` are
/// included in the snapshot.
pub fn prepare_sqlite_import(data_dir: &Path) -> Result<PreparedSqliteImport, StoreError> {
    let source_path = data_dir.join(SQLITE_FILENAME);
    let source = open_source(&source_path)?;
    let schema_version = read_schema_version(&source)?;
    if schema_version > SQLITE_SCHEMA_VERSION {
        return Err(StoreError::Migration(format!(
            "source database schema is v{schema_version}, but this binary only knows \
             v{SQLITE_SCHEMA_VERSION}; refusing clustering import without changing {}",
            data_dir.display()
        )));
    }
    let cluster_id = read_cluster_id(&source)?;
    // The legacy row importer has no optional purpose-material inventory.
    // Refuse before altering migration artifacts rather than discard sealed
    // keys or repair their schema. Replicated restore uses the full image.
    let purpose_tables: i64 = source.query_row("SELECT count(*) FROM sqlite_master WHERE name IN ('sharing_catalogue_keys','sharing_file_locator_keys','sharing_purpose_key_installation','sharing_purpose_key_archive','sharing_purpose_transaction_guard')",[],|row|row.get(0))?;
    if purpose_tables != 0 {
        return Err(StoreError::Migration("sharing purpose material requires an explicit preserved-image migration; legacy SQLite import is pending without changing sealed rows".to_owned()));
    }

    remove_abandoned_incoming(data_dir)?;

    let migration_dir = data_dir.join(MIGRATION_DIRNAME);
    std::fs::create_dir_all(&migration_dir)
        .map_err(|error| migration_io("creating", &migration_dir, error))?;
    sync_directory(data_dir)?;
    remove_abandoned_backup_temps(&migration_dir)?;

    let temporary_path = migration_dir.join(format!(
        ".{SQLITE_FILENAME}.{}.incoming",
        uuid::Uuid::new_v4()
    ));
    let prepared = create_backup(
        &source,
        &source_path,
        schema_version,
        &cluster_id,
        &migration_dir,
        &temporary_path,
    );
    if let Err(error) = prepared {
        return match remove_file_if_present(&temporary_path) {
            Ok(()) => Err(error),
            Err(cleanup) => Err(StoreError::Migration(format!(
                "{error}; additionally failed to clean temporary backup: {cleanup}"
            ))),
        };
    }
    let prepared = prepared?;
    prune_migration_backups(&migration_dir, &prepared.backup_path)?;
    Ok(prepared)
}

/// Keep the newest few source backups and delete the rest.
///
/// Backups are content-addressed, so a repeated attempt against an unchanged
/// source reuses one file. But a failed activation leaves a recovery boot that
/// serves traffic and mutates `plurx.db`, so the next retry addresses different
/// content and writes another full-size copy. Unbounded, a persistently failing
/// activation fills the media server's data volume with complete database
/// copies. Retention is by modification time and never removes the backup this
/// attempt is about to import.
fn prune_migration_backups(migration_dir: &Path, keep: &Path) -> Result<(), StoreError> {
    let mut backups = Vec::new();
    for entry in std::fs::read_dir(migration_dir)
        .map_err(|error| migration_io("reading", migration_dir, error))?
    {
        let entry = entry.map_err(|error| migration_io("reading", migration_dir, error))?;
        let path = entry.path();
        if path == keep || path.extension().is_none_or(|ext| ext != "db") {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .map_err(|error| migration_io("reading", &path, error))?;
        backups.push((modified, path));
    }
    if backups.len() < MIGRATION_BACKUP_RETENTION {
        return Ok(());
    }
    // Newest first, so the tail past the retained window is what goes. `keep`
    // is excluded above rather than counted, so retention is "this attempt's
    // backup plus the previous MIGRATION_BACKUP_RETENTION - 1".
    backups.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    for (_, path) in backups.drain(MIGRATION_BACKUP_RETENTION - 1..) {
        remove_file_if_present(&path)?;
    }
    sync_directory(migration_dir)
}

fn open_source(path: &Path) -> Result<Connection, StoreError> {
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| {
        StoreError::Migration(format!(
            "opening SQLite import source {}: {error}",
            path.display()
        ))
    })
}

fn read_schema_version(connection: &Connection) -> Result<i64, StoreError> {
    connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|error| StoreError::Migration(format!("reading source schema version: {error}")))
}

fn read_cluster_id(connection: &Connection) -> Result<String, StoreError> {
    connection
        .query_row(
            "SELECT value FROM settings WHERE key = 'instance.id'",
            [],
            |row| row.get::<_, String>(0),
        )
        .map_err(|error| StoreError::Migration(format!("reading source instance.id: {error}")))
        .and_then(|cluster_id| {
            if cluster_id.trim().is_empty() {
                Err(StoreError::Migration(
                    "source instance.id is empty".to_owned(),
                ))
            } else {
                Ok(cluster_id)
            }
        })
}

fn remove_abandoned_incoming(data_dir: &Path) -> Result<(), StoreError> {
    let incoming = data_dir.join(HIQLITE_INCOMING_DIRNAME);
    let metadata = match std::fs::symlink_metadata(&incoming) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(migration_io("inspecting", &incoming, error)),
    };
    if metadata.file_type().is_dir() && !metadata.file_type().is_symlink() {
        std::fs::remove_dir_all(&incoming)
            .map_err(|error| migration_io("removing abandoned", &incoming, error))?;
    } else {
        std::fs::remove_file(&incoming)
            .map_err(|error| migration_io("removing abandoned", &incoming, error))?;
    }
    sync_directory(data_dir)
}

fn remove_abandoned_backup_temps(migration_dir: &Path) -> Result<(), StoreError> {
    let mut removed = false;
    let entries = std::fs::read_dir(migration_dir)
        .map_err(|error| migration_io("reading", migration_dir, error))?;
    for entry in entries {
        let entry = entry.map_err(|error| migration_io("reading", migration_dir, error))?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if is_backup_temp_artifact(&name) {
            let path = entry.path();
            let metadata = std::fs::symlink_metadata(&path)
                .map_err(|error| migration_io("inspecting", &path, error))?;
            if metadata.file_type().is_dir() && !metadata.file_type().is_symlink() {
                return Err(StoreError::Migration(format!(
                    "refusing to recursively remove unexpected backup staging directory {}",
                    path.display()
                )));
            }
            std::fs::remove_file(&path)
                .map_err(|error| migration_io("removing abandoned", &path, error))?;
            removed = true;
        }
    }
    if removed {
        sync_directory(migration_dir)?;
    }
    Ok(())
}

fn is_backup_temp_artifact(name: &str) -> bool {
    let Some(remainder) = name.strip_prefix(&format!(".{SQLITE_FILENAME}.")) else {
        return false;
    };
    let Some((identifier, suffix)) = remainder.split_once(".incoming") else {
        return false;
    };
    !identifier.is_empty() && matches!(suffix, "" | "-wal" | "-shm")
}

fn create_backup(
    source: &Connection,
    source_path: &Path,
    schema_version: i64,
    cluster_id: &str,
    migration_dir: &Path,
    temporary_path: &Path,
) -> Result<PreparedSqliteImport, StoreError> {
    create_private_file(temporary_path)?;
    let mut destination = Connection::open(temporary_path).map_err(|error| {
        StoreError::Migration(format!(
            "opening temporary SQLite backup {}: {error}",
            temporary_path.display()
        ))
    })?;
    {
        let backup = Backup::new(source, &mut destination).map_err(|error| {
            StoreError::Migration(format!("starting SQLite online backup: {error}"))
        })?;
        backup
            .run_to_completion(256, Duration::from_millis(10), None)
            .map_err(|error| {
                StoreError::Migration(format!("copying SQLite import source: {error}"))
            })?;
    }
    destination
        .pragma_update(None, "journal_mode", "DELETE")
        .map_err(|error| {
            StoreError::Migration(format!(
                "canonicalizing SQLite backup journal mode: {error}"
            ))
        })?;
    let copied_version = read_schema_version(&destination)?;
    if copied_version != schema_version {
        return Err(StoreError::Migration(format!(
            "SQLite backup schema changed during import preparation: \
             source v{schema_version}, backup v{copied_version}"
        )));
    }
    let integrity: String = destination
        .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))
        .map_err(|error| StoreError::Migration(format!("checking SQLite backup: {error}")))?;
    if integrity != "ok" {
        return Err(StoreError::Migration(format!(
            "SQLite backup failed quick_check: {integrity}"
        )));
    }
    drop(destination);

    // SQLite is closed. On Windows the flush needs a write-capable file
    // handle, and publication needs a write-through same-volume move.
    crate::storage::durability::sync_regular(temporary_path)
        .map_err(|error| migration_io("syncing", temporary_path, error))?;
    let backup_sha256 = sha256_file(temporary_path)?;
    let backup_path = migration_dir.join(format!("plurx-v{schema_version}-{backup_sha256}.db"));

    if backup_path.exists() {
        let existing_sha256 = sha256_file(&backup_path)?;
        if existing_sha256 != backup_sha256 {
            return Err(StoreError::Migration(format!(
                "existing migration backup {} does not match its content-addressed name",
                backup_path.display()
            )));
        }
        remove_file_if_present(temporary_path)?;
    } else {
        #[cfg(windows)]
        let publish = crate::storage::durability::publish_new_file(temporary_path, &backup_path);
        #[cfg(not(windows))]
        let publish = std::fs::rename(temporary_path, &backup_path);
        match publish {
            Ok(()) => {}
            Err(error) if backup_path.exists() => {
                let existing_sha256 = sha256_file(&backup_path)?;
                if existing_sha256 != backup_sha256 {
                    return Err(migration_io("publishing", &backup_path, error));
                }
                remove_file_if_present(temporary_path)?;
            }
            Err(error) => return Err(migration_io("publishing", &backup_path, error)),
        }
        sync_directory(migration_dir)?;
    }

    Ok(PreparedSqliteImport {
        source_path: source_path.to_owned(),
        backup_path,
        backup_sha256,
        schema_version,
        cluster_id: cluster_id.to_owned(),
    })
}

fn create_private_file(path: &Path) -> Result<(), StoreError> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options
        .open(path)
        .map_err(|error| migration_io("creating", path, error))?;
    file.write_all(&[])
        .map_err(|error| migration_io("initializing", path, error))
}

fn sha256_file(path: &Path) -> Result<String, StoreError> {
    let mut file = File::open(path).map_err(|error| migration_io("opening", path, error))?;
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| migration_io("hashing", path, error))?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(hex::encode(digest.finalize()))
}

fn remove_file_if_present(path: &Path) -> Result<(), StoreError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(migration_io("removing temporary", path, error)),
    }
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> Result<(), StoreError> {
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| migration_io("syncing directory", path, error))
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> Result<(), StoreError> {
    Ok(())
}

fn migration_io(action: &str, path: &Path, error: std::io::Error) -> StoreError {
    StoreError::Migration(format!("{action} {}: {error}", path.display()))
}

#[cfg(test)]
mod tests;

#[cfg(all(test, feature = "hiqlite-store"))]
mod resource_custody_tests;

#[cfg(feature = "hiqlite-store")]
pub mod status {
    //! User-facing replication status derived from the selected durable backend.
    //!
    //! This is deliberately a read-only projection. Membership changes belong to
    //! M3; this module only turns the backend and Raft metrics the daemon already
    //! has into an honest answer about watch-state convergence.

    use std::collections::{BTreeMap, BTreeSet};
    use std::future::Future;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    pub use hiqlite::{
        BoundedWalError, SnapshotTransportObservation, SnapshotTransportPhase,
        SnapshotTransportStatus, WalRecoveryObservation, WalRuntimeState, WalStatusSnapshot,
    };
    use hiqlite::{
        Client, DbQuorumWatermark, LocalDbRaftMetrics, LocalDbRaftSnapshot, LocalDbSnapshotMetrics,
        LocalSnapshotTransportStatus,
    };

    /// The Hiqlite client type, re-exported for `tests/hiqlite_tls_provider.rs`.
    ///
    /// That test has to build a real client in a test binary of its own, with no
    /// rustls crypto provider installed first — the state a fresh daemon process
    /// is in. An integration test cannot see `plurx-core`'s own dependencies, so
    /// the type has to reach it through here. Not part of the supported surface.
    #[doc(hidden)]
    pub use hiqlite::Client as HiqliteClient;
    use std::sync::{Arc, Mutex};

    const PASSIVE_METRICS_REFRESH: Duration =
        crate::cluster::timing::serving::PASSIVE_METRICS_REFRESH;
    const PASSIVE_METRICS_FRESHNESS_SECS: u64 =
        crate::cluster::timing::serving::PASSIVE_METRICS_FRESHNESS_SECS;
    const QUORUM_WATERMARK_REFRESH: Duration =
        crate::cluster::timing::serving::QUORUM_WATERMARK_REFRESH;
    const QUORUM_WATERMARK_TIMEOUT: Duration =
        crate::cluster::timing::serving::QUORUM_WATERMARK_TIMEOUT;
    const REPLICATION_SETTLE: Duration = crate::cluster::timing::serving::REPLICATION_SETTLE;
    /// How long one quorum confirmation proves this node's authority to serve
    /// from its replica. The route cache of playback-start E1c holds a fact it
    /// observed directly (a row it committed, or a quorum read) for the same
    /// lease and no longer, so a node without a serving proof costs one quorum
    /// read per session per lease (`docs/streaming/PLAYBACK-START-E1-BUILD.md`
    /// §4.4): one time bound, the proof's own.
    pub const QUORUM_WATERMARK_LEASE: Duration =
        crate::cluster::timing::serving::QUORUM_WATERMARK_LEASE;
    /// How many quorum confirmations of the current generation a node keeps,
    /// so a confirmation it catches up to after a newer one has landed still
    /// proves authority until its own lease ends (C1 of
    /// `docs/cluster/PLAYBACK-QUORUM-GAPS-RCA.md`).
    ///
    /// The sampler starts one attempt at a time, on an interval that skips
    /// missed ticks. So the start of attempt `k + 2` is always more than one
    /// period after the start of attempt `k`, and the oldest of six entries is
    /// at least three periods older than the newest: 1.5 s at the 500 ms
    /// cadence, already past the 1 s lease. With evenly spaced starts at a
    /// 250 ms cadence the oldest is 1.25 s old. Dropping it can only lose
    /// eligibility, never grant it.
    const QUORUM_CONFIRMATIONS: usize = 6;

    pub use crate::cluster::replication_status::{
        DbSnapshotHistogram, DbSnapshotLastOutcome, DbSnapshotMetricsSnapshot,
        PassiveRaftMetricsView, PassiveRaftSample, QuorumWatermarkSample, ReplicationBackend,
        ReplicationHealth, ReplicationStatus, StateMachineBytes,
        DB_SNAPSHOT_HISTOGRAM_BOUNDS_NANOS,
    };

    /// Backend-neutral facts needed to classify one replicated-store sample.
    ///
    /// The cluster harness constructs this from real three-voter metrics too, so
    /// the degraded contract exercises this production classifier rather than a
    /// test-only imitation.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ReplicationObservation {
        pub running: bool,
        pub leader_known: bool,
        pub voter_count: usize,
        /// The last entry this observation covers. A settled read covers the
        /// log it began with, which may be older than what has applied since.
        pub last_log_index: Option<u64>,
        pub last_applied_term: Option<u64>,
        pub last_applied_index: Option<u64>,
        /// Leader-known match index for every other voter. `None` means the leader
        /// has not observed that voter at any index yet. Followers have no map.
        pub peer_matched_indexes: Option<Vec<Option<u64>>>,
    }

    /// One quorum proof, captured while this node was eligible to serve on it.
    ///
    /// Held so serving can continue on a proof that is still inside its own
    /// lease when a *newer* watermark arrives that this node has not applied
    /// yet. Publishing a newer watermark overwrites the anchor in the atomics,
    /// so without this copy the older proof's original deadline is simply lost
    /// and eligibility drops the instant apply falls one entry behind — even
    /// though the proof the node was already serving under had not expired.
    ///
    /// Opaque to the holder. Every field is compared, never read back out and
    /// never rewritten: `started_nanos` in particular is the *original* anchor
    /// and the only deadline this proof will ever have. A catch-up does not
    /// restamp it, a newer watermark does not extend it, and a sampling error
    /// does not refresh it — the proof simply expires when it was always going
    /// to expire.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServingProof {
        term: u64,
        leader: u64,
        local_observation_epoch: u64,
        committed_index: u64,
        started_nanos: u64,
    }

    /// Private, single-operation state retained across one local query.
    /// Callers never receive or replay this capability directly.
    struct BoundedReplicaPermit {
        metrics: PassiveRaftMetrics,
        current_term: u64,
        leader_id: u64,
        committed_index: u64,
        applied_index: u64,
        local_observation_epoch: u64,
        watermark_started_nanos: u64,
        max_apply_lag_entries: u64,
    }

    impl BoundedReplicaPermit {
        fn remains_valid(&self) -> bool {
            let elapsed = self.metrics.started_at.elapsed();
            self.remains_valid_at(elapsed.as_secs(), duration_nanos(elapsed))
        }

        fn remains_valid_at(&self, elapsed_seconds: u64, elapsed_nanos: u64) -> bool {
            let original_deadline_valid = elapsed_nanos
                .saturating_sub(self.watermark_started_nanos)
                < duration_nanos(QUORUM_WATERMARK_LEASE);
            original_deadline_valid
                && self
                    .metrics
                    .bounded_replica_state_at(
                        elapsed_seconds,
                        elapsed_nanos,
                        self.max_apply_lag_entries,
                    )
                    .is_some_and(|current| {
                        current.current_term == self.current_term
                            && current.leader_id == self.leader_id
                            && current.committed_index >= self.committed_index
                            && current.local_observation_epoch == self.local_observation_epoch
                            && current.applied_index >= self.applied_index
                    })
        }
    }

    struct BoundedReplicaState {
        current_term: u64,
        leader_id: u64,
        committed_index: u64,
        applied_index: u64,
        local_observation_epoch: u64,
        watermark_started_nanos: u64,
    }

    /// Every field the locally bound serving and bounded-replica rules read,
    /// taken in one pass under `sequence` (`PassiveRaftMetrics::read_watermark_view`),
    /// so the two rules cannot drift apart on what an eligible proof is.
    struct WatermarkView {
        published: bool,
        sampled_elapsed: u64,
        current_term: u64,
        last_applied_present: bool,
        applied_index: u64,
        leader_known: bool,
        current_leader_present: bool,
        leader_id: u64,
        local_observation_epoch: u64,
        watermark_published: bool,
        watermark_term: u64,
        watermark_leader: u64,
        committed_index: u64,
        local_read_protocol_version: u64,
        watermark_started_nanos: u64,
        watermark_local_epoch: u64,
        watermark_invalidated: bool,
        confirmation_count: u64,
        confirmation_next: u64,
        /// `(committed_index, started_nanos)` per ring slot.
        confirmations: [(u64, u64); QUORUM_CONFIRMATIONS],
    }

    impl WatermarkView {
        /// The checks both rules share: a fresh local sample, a published
        /// and uninvalidated watermark, a local observation bound to the
        /// watermark's term, leader and epoch, and this binary's local-read
        /// protocol. Neither the watermark's own lease nor apply lag is
        /// judged here; each rule judges those its own way.
        fn bound_to_current_generation(&self, elapsed_seconds: u64) -> bool {
            let local_valid = self.published
                && elapsed_seconds.saturating_sub(self.sampled_elapsed)
                    <= PASSIVE_METRICS_FRESHNESS_SECS;
            let local_binding_valid = self.last_applied_present
                && self.leader_known
                && self.current_leader_present
                && self.current_term == self.watermark_term
                && self.leader_id == self.watermark_leader
                && self.local_observation_epoch == self.watermark_local_epoch;
            local_valid
                && self.watermark_published
                && !self.watermark_invalidated
                && local_binding_valid
                && self.local_read_protocol_version == hiqlite::DB_LOCAL_READ_PROTOCOL_VERSION
        }
    }

    /// Process-local diagnostic evidence. It carries no serving authority.
    #[derive(Clone, Debug, Default)]
    pub struct QuorumAttemptSnapshot {
        pub sequence: u64,
        pub started_nanos: u64,
        pub tick_lateness_ms: u64,
        pub phase: &'static str,
        pub age_ms: u64,
        pub target_leader: Option<u64>,
        pub latest_outcome: Option<&'static str>,
        pub latest_error_category: Option<&'static str>,
        pub latest_error_reason: Option<&'static str>,
        pub last_completed_sequence: u64,
        pub in_flight: bool,
    }

    /// One quorum confirmation kept in the ring. Its term, leader, local
    /// observation epoch and local-read protocol are the current watermark's:
    /// the ring is cleared whenever any of them changes.
    #[derive(Default)]
    struct QuorumConfirmationSlot {
        committed_index: AtomicU64,
        started_nanos: AtomicU64,
    }

    #[derive(Default)]
    struct PassiveRaftMetricsAtomics {
        sequence: AtomicU64,
        published: AtomicBool,
        current_term: AtomicU64,
        node_id: AtomicU64,
        last_applied_present: AtomicBool,
        last_applied_index: AtomicU64,
        leader_known: AtomicBool,
        is_leader: AtomicBool,
        sampled_elapsed: AtomicU64,
        errors: AtomicU64,
        leader_changes: AtomicU64,
        last_known_leader_present: AtomicBool,
        last_known_leader: AtomicU64,
        current_leader_present: AtomicBool,
        current_leader: AtomicU64,
        local_observation_epoch: AtomicU64,
        watermark_published: AtomicBool,
        watermark_term: AtomicU64,
        watermark_leader: AtomicU64,
        watermark_committed_index: AtomicU64,
        watermark_local_read_protocol_version: AtomicU64,
        watermark_started_nanos: AtomicU64,
        watermark_local_epoch: AtomicU64,
        watermark_errors: AtomicU64,
        watermark_invalidated: AtomicBool,
        /// Confirmations of the current watermark generation, oldest at
        /// `confirmation_next` once the ring is full. Written and read under
        /// `sequence`, like every other watermark field.
        confirmations: [QuorumConfirmationSlot; QUORUM_CONFIRMATIONS],
        confirmation_count: AtomicU64,
        confirmation_next: AtomicU64,
        /// Times a full ring had to drop a confirmation that was still live.
        /// The sampler's spacing makes it impossible today; it is counted
        /// and logged, outside the write section, if a cadence change ever
        /// makes it happen.
        confirmations_dropped_live: AtomicU64,
        state_machine_bytes_present: AtomicBool,
        state_machine_db_bytes: AtomicU64,
        state_machine_wal_bytes: AtomicU64,
        state_machine_snapshots_bytes: AtomicU64,
        state_machine_logs_bytes: AtomicU64,
        sampler_started: AtomicBool,
        quorum_attempt: std::sync::Mutex<QuorumAttemptSnapshot>,
    }

    /// Narrow atomics-only handle for passive local Raft observability.
    #[derive(Clone)]
    pub struct PassiveRaftMetrics {
        inner: Arc<PassiveRaftMetricsAtomics>,
        started_at: Instant,
        local_source: bool,
        watermark_source: bool,
        watermark_requires_local_binding: bool,
        snapshot_metrics: Option<LocalDbSnapshotMetrics>,
        state_machine_path: Option<PathBuf>,
        state_machine_filename: Option<String>,
    }

    impl PassiveRaftMetrics {
        fn new(local_source: bool) -> Self {
            Self {
                inner: Arc::new(PassiveRaftMetricsAtomics::default()),
                started_at: Instant::now(),
                local_source,
                watermark_source: local_source,
                watermark_requires_local_binding: local_source,
                snapshot_metrics: None,
                state_machine_path: None,
                state_machine_filename: None,
            }
        }

        /// A distinct serving process has no local replica to bind or lag to.
        /// Its readiness may use only the short quorum authority lease; this
        /// mode deliberately exposes no local source and no apply-lag value.
        fn remote_authority() -> Self {
            Self {
                inner: Arc::new(PassiveRaftMetricsAtomics::default()),
                started_at: Instant::now(),
                local_source: false,
                watermark_source: true,
                watermark_requires_local_binding: false,
                snapshot_metrics: None,
                state_machine_path: None,
                state_machine_filename: None,
            }
        }

        fn with_snapshot_metrics(mut self, metrics: Option<LocalDbSnapshotMetrics>) -> Self {
            self.snapshot_metrics = metrics;
            self
        }

        fn with_state_machine_path(
            mut self,
            data_dir: PathBuf,
            filename: impl Into<String>,
        ) -> Self {
            self.state_machine_path = Some(data_dir);
            self.state_machine_filename = Some(filename.into());
            self
        }

        fn sample_state_machine_bytes(&self) -> std::io::Result<()> {
            let (Some(data_dir), Some(filename)) =
                (&self.state_machine_path, &self.state_machine_filename)
            else {
                return Ok(());
            };
            let sample = state_machine_bytes(data_dir, filename)?;
            let sequence = self.begin_write();
            self.inner
                .state_machine_db_bytes
                .store(sample.db, Ordering::Relaxed);
            self.inner
                .state_machine_wal_bytes
                .store(sample.wal, Ordering::Relaxed);
            self.inner
                .state_machine_snapshots_bytes
                .store(sample.snapshots, Ordering::Relaxed);
            self.inner
                .state_machine_logs_bytes
                .store(sample.logs, Ordering::Relaxed);
            self.inner
                .state_machine_bytes_present
                .store(true, Ordering::Relaxed);
            self.end_write(sequence);
            Ok(())
        }

        /// Construct one current local/quorum proof for deterministic Store
        /// boundary contracts. Production obtains both observations from the
        /// live passive sampler; this helper is absent without the validation
        /// feature.
        #[cfg(feature = "cluster-read-cost-validation")]
        #[doc(hidden)]
        #[must_use]
        pub fn validation_bounded_ready() -> Self {
            Self::validation_bounded_ready_applied(41)
        }

        /// [`Self::validation_bounded_ready`] with a caught-up replica at
        /// `applied_index`, so a contract can place a read-your-write fence
        /// above or below what this node has applied.
        #[cfg(feature = "cluster-read-cost-validation")]
        #[doc(hidden)]
        #[must_use]
        pub fn validation_bounded_ready_applied(applied_index: u64) -> Self {
            let metrics = Self::new(true);
            assert!(metrics.publish_at(
                &LocalDbRaftSnapshot {
                    running: true,
                    node_id: 1,
                    current_term: 7,
                    current_leader: Some(1),
                    last_applied_term: Some(7),
                    last_applied_index: Some(applied_index),
                },
                0,
            ));
            assert!(metrics.publish_watermark_at(
                DbQuorumWatermark {
                    term: 7,
                    leader_id: 1,
                    committed_index: applied_index,
                    local_read_protocol_version: hiqlite::DB_LOCAL_READ_PROTOCOL_VERSION,
                },
                0,
                0,
            ));
            metrics
        }

        /// Publish a quorum confirmation of `committed_index` whose attempt
        /// starts now, with this node's sampled apply caught up to it — the
        /// generation [`Self::validation_bounded_ready`] uses. An applied-view
        /// contract uses it to meet (or, above the real replica, to miss) a
        /// floor recorded earlier.
        #[cfg(feature = "cluster-read-cost-validation")]
        #[doc(hidden)]
        pub fn validation_confirm_now(&self, committed_index: u64) {
            let elapsed = self.started_at.elapsed();
            assert!(self.publish_at(
                &LocalDbRaftSnapshot {
                    running: true,
                    node_id: 1,
                    current_term: 7,
                    current_leader: Some(1),
                    last_applied_term: Some(7),
                    last_applied_index: Some(committed_index),
                },
                elapsed.as_secs(),
            ));
            let started = duration_nanos(elapsed);
            assert!(self.publish_watermark_at(
                DbQuorumWatermark {
                    term: 7,
                    leader_id: 1,
                    committed_index,
                    local_read_protocol_version: hiqlite::DB_LOCAL_READ_PROTOCOL_VERSION,
                },
                started,
                started,
            ));
        }

        /// Revoke the current proof inside a validation-only local operation,
        /// exercising production's post-query discard and Authority fallback.
        #[cfg(feature = "cluster-read-cost-validation")]
        #[doc(hidden)]
        pub fn validation_revoke_bounded_proof(&self) {
            let sequence = self.begin_write();
            self.inner
                .watermark_invalidated
                .store(true, Ordering::Relaxed);
            self.clear_confirmations();
            self.end_write(sequence);
        }

        /// Read the in-flight attempt without waiting for the request or Store.
        #[must_use]
        pub fn quorum_attempt(&self) -> QuorumAttemptSnapshot {
            let mut attempt = self
                .inner
                .quorum_attempt
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            attempt.age_ms = self.elapsed_nanos().saturating_sub(attempt.started_nanos) / 1_000_000;
            attempt
        }

        fn begin_quorum_attempt(&self, tick_lateness_ms: u64) -> u64 {
            let target_leader = self.snapshot().sample.and_then(|sample| sample.leader_id);
            let mut attempt = self
                .inner
                .quorum_attempt
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let sequence = attempt.sequence.saturating_add(1);
            *attempt = QuorumAttemptSnapshot {
                sequence,
                started_nanos: self.elapsed_nanos(),
                tick_lateness_ms,
                phase: "request_round_trip",
                target_leader,
                in_flight: true,
                latest_outcome: attempt.latest_outcome,
                latest_error_category: attempt.latest_error_category,
                latest_error_reason: attempt.latest_error_reason,
                last_completed_sequence: attempt.last_completed_sequence,
                ..Default::default()
            };
            sequence
        }

        fn finish_quorum_attempt(
            &self,
            outcome: &'static str,
            error: Option<(&'static str, &'static str)>,
        ) {
            let mut attempt = self
                .inner
                .quorum_attempt
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            attempt.in_flight = false;
            attempt.phase = "local_publication";
            attempt.latest_outcome = Some(outcome);
            attempt.last_completed_sequence = attempt.sequence;
            attempt.latest_error_category = error.map(|(category, _)| category);
            attempt.latest_error_reason = error.map(|(_, reason)| reason);
        }

        /// Read one coherent snapshot without locks, Store access, or IO.
        #[must_use]
        pub fn snapshot(&self) -> PassiveRaftMetricsView {
            let elapsed = self.started_at.elapsed();
            self.snapshot_at_times(elapsed.as_secs(), duration_nanos(elapsed))
        }

        /// Run exactly one local read between bounded-replica issue and
        /// revalidation boundaries.
        ///
        /// Remote-only serving processes and SQLite backends always return
        /// `None` without invoking `local_read`. A result is discarded when
        /// the proof expires, changes generation, or exceeds the entry budget
        /// while the query is running. Store code must then perform its named
        /// authority fallback.
        #[cfg(test)]
        pub(crate) async fn run_bounded_replica<T, F, Fut>(
            &self,
            max_apply_lag_entries: u64,
            local_read: F,
        ) -> Option<T>
        where
            F: FnOnce() -> Fut,
            Fut: Future<Output = T>,
        {
            self.run_bounded_replica_after(max_apply_lag_entries, 0, local_read)
                .await
        }

        /// [`Self::run_bounded_replica`] that additionally requires this
        /// node to have applied `min_applied_index` — a read-your-write fence
        /// (K-04 M2). The permit is issued only when the sampled applied
        /// index already reaches it, and the permit's own revalidation keeps
        /// the applied index from moving below the one it was issued at, so
        /// the fence holds for the whole local read.
        pub(crate) async fn run_bounded_replica_after<T, F, Fut>(
            &self,
            max_apply_lag_entries: u64,
            min_applied_index: u64,
            local_read: F,
        ) -> Option<T>
        where
            F: FnOnce() -> Fut,
            Fut: Future<Output = T>,
        {
            let elapsed = self.started_at.elapsed();
            let permit = self.try_bounded_replica_at(
                elapsed.as_secs(),
                duration_nanos(elapsed),
                max_apply_lag_entries,
            )?;
            if permit.applied_index < min_applied_index {
                return None;
            }
            let result = local_read().await;
            permit.remains_valid().then_some(result)
        }

        fn try_bounded_replica_at(
            &self,
            elapsed_seconds: u64,
            elapsed_nanos: u64,
            max_apply_lag_entries: u64,
        ) -> Option<BoundedReplicaPermit> {
            let state = self.bounded_replica_state_at(
                elapsed_seconds,
                elapsed_nanos,
                max_apply_lag_entries,
            )?;
            Some(BoundedReplicaPermit {
                metrics: self.clone(),
                current_term: state.current_term,
                leader_id: state.leader_id,
                committed_index: state.committed_index,
                applied_index: state.applied_index,
                local_observation_epoch: state.local_observation_epoch,
                watermark_started_nanos: state.watermark_started_nanos,
                max_apply_lag_entries,
            })
        }

        /// The proof this node is serving under, if it is eligible right now.
        ///
        /// Eligible here means what serving eligibility has always meant on a
        /// locally bound voter: a valid watermark whose committed index this
        /// node has actually applied. Capturing it only in that state is what
        /// makes the retention below a *continuation* of an eligibility this
        /// node already had, rather than a new claim to one it never earned.
        ///
        /// `None` for a remote-authority process, which has no local replica
        /// to fall behind and therefore never loses eligibility this way, and
        /// for the plain SQLite backend, which is not quorum managed at all.
        pub fn eligible_serving_proof(&self) -> Option<ServingProof> {
            let elapsed = self.started_at.elapsed();
            self.eligible_serving_proof_at(elapsed.as_secs(), duration_nanos(elapsed))
        }

        fn eligible_serving_proof_at(
            &self,
            elapsed_seconds: u64,
            elapsed_nanos: u64,
        ) -> Option<ServingProof> {
            // Zero lag is the eligibility condition, and `bounded_replica_state_at`
            // already answers it consistently under the seqlock: a budget of
            // zero grants state only when the applied index has reached the
            // committed one. Reusing it keeps one definition of an eligible
            // locally bound proof rather than a second that can drift from it.
            if let Some(state) = self.bounded_replica_state_at(elapsed_seconds, elapsed_nanos, 0) {
                return Some(ServingProof {
                    term: state.current_term,
                    leader: state.leader_id,
                    local_observation_epoch: state.local_observation_epoch,
                    committed_index: state.committed_index,
                    started_nanos: state.watermark_started_nanos,
                });
            }
            // Failing that, any confirmation of the current generation that
            // this node has applied and that is still inside its own lease.
            // A newer watermark this node has not caught up to yet does not
            // take away a proof it has already earned on an older one.
            self.applied_confirmation_proof_at(elapsed_seconds, elapsed_nanos)
        }

        /// The newest kept confirmation this node has applied whose own lease
        /// is still running, as a proof carrying that confirmation's original
        /// deadline. Every binding and freshness check
        /// `bounded_replica_state_at` applies to the current watermark is
        /// applied to the confirmation (both read one [`WatermarkView`] and
        /// share [`WatermarkView::bound_to_current_generation`]); only the
        /// zero-lag test against the *newest* committed index is replaced by
        /// `applied >= committed` for this one. The bounded-replica read rules
        /// do not use this.
        fn applied_confirmation_proof_at(
            &self,
            elapsed_seconds: u64,
            elapsed_nanos: u64,
        ) -> Option<ServingProof> {
            let view = self.read_watermark_view()?;
            if !view.bound_to_current_generation(elapsed_seconds) {
                return None;
            }
            let count = usize::try_from(view.confirmation_count)
                .unwrap_or(QUORUM_CONFIRMATIONS)
                .min(QUORUM_CONFIRMATIONS);
            let next = usize::try_from(view.confirmation_next).unwrap_or(0) % QUORUM_CONFIRMATIONS;
            // Newest first: the proof is anchored on the latest confirmation
            // that qualifies, which has the latest deadline.
            (1..=count)
                .map(|back| {
                    view.confirmations[(next + QUORUM_CONFIRMATIONS - back) % QUORUM_CONFIRMATIONS]
                })
                .find(|(committed_index, started_nanos)| {
                    view.applied_index >= *committed_index
                        && elapsed_nanos.saturating_sub(*started_nanos)
                            < duration_nanos(QUORUM_WATERMARK_LEASE)
                })
                .map(|(committed_index, started_nanos)| ServingProof {
                    term: view.watermark_term,
                    leader: view.watermark_leader,
                    local_observation_epoch: view.watermark_local_epoch,
                    committed_index,
                    started_nanos,
                })
        }

        /// One consistent read, under `sequence`, of every field the
        /// locally bound serving and bounded-replica rules look at, ring
        /// included. `None` when this node's metrics are not locally bound to
        /// a watermark at all.
        fn read_watermark_view(&self) -> Option<WatermarkView> {
            if !self.local_source
                || !self.watermark_source
                || !self.watermark_requires_local_binding
            {
                return None;
            }
            loop {
                let before = self.inner.sequence.load(Ordering::Acquire);
                if before & 1 != 0 {
                    std::hint::spin_loop();
                    continue;
                }
                let mut confirmations = [(0_u64, 0_u64); QUORUM_CONFIRMATIONS];
                for (slot, kept) in self.inner.confirmations.iter().zip(&mut confirmations) {
                    *kept = (
                        slot.committed_index.load(Ordering::Relaxed),
                        slot.started_nanos.load(Ordering::Relaxed),
                    );
                }
                let view = WatermarkView {
                    published: self.inner.published.load(Ordering::Relaxed),
                    sampled_elapsed: self.inner.sampled_elapsed.load(Ordering::Relaxed),
                    current_term: self.inner.current_term.load(Ordering::Relaxed),
                    last_applied_present: self.inner.last_applied_present.load(Ordering::Relaxed),
                    applied_index: self.inner.last_applied_index.load(Ordering::Relaxed),
                    leader_known: self.inner.leader_known.load(Ordering::Relaxed),
                    current_leader_present: self
                        .inner
                        .current_leader_present
                        .load(Ordering::Relaxed),
                    leader_id: self.inner.current_leader.load(Ordering::Relaxed),
                    local_observation_epoch: self
                        .inner
                        .local_observation_epoch
                        .load(Ordering::Relaxed),
                    watermark_published: self.inner.watermark_published.load(Ordering::Relaxed),
                    watermark_term: self.inner.watermark_term.load(Ordering::Relaxed),
                    watermark_leader: self.inner.watermark_leader.load(Ordering::Relaxed),
                    committed_index: self.inner.watermark_committed_index.load(Ordering::Relaxed),
                    local_read_protocol_version: self
                        .inner
                        .watermark_local_read_protocol_version
                        .load(Ordering::Relaxed),
                    watermark_started_nanos: self
                        .inner
                        .watermark_started_nanos
                        .load(Ordering::Relaxed),
                    watermark_local_epoch: self.inner.watermark_local_epoch.load(Ordering::Relaxed),
                    watermark_invalidated: self.inner.watermark_invalidated.load(Ordering::Relaxed),
                    confirmation_count: self.inner.confirmation_count.load(Ordering::Relaxed),
                    confirmation_next: self.inner.confirmation_next.load(Ordering::Relaxed),
                    confirmations,
                };
                let after = self.inner.sequence.load(Ordering::Acquire);
                if before == after {
                    return Some(view);
                }
            }
        }

        /// The floor behind an applied view (playback-start E1 §4.2): the
        /// lowest committed index among the kept quorum confirmations whose
        /// attempt started strictly after `at`, on this process's monotonic
        /// clock — the clock the sampler stamps attempts with.
        ///
        /// A confirmation started after `at` carries a read index at least the
        /// leader's commit index at `at`. So once this node has applied it, its
        /// replica holds every write this process had acknowledged by `at` and
        /// every committed row a quorum read returned by then. The lowest such
        /// index is the easiest to satisfy and proves exactly as much.
        ///
        /// `None` until such a confirmation exists, and always on a process
        /// that is not locally bound (a remote-authority client has no replica
        /// to apply it to). This answers the floor only; serving still needs
        /// [`Self::eligible_serving_proof`].
        #[must_use]
        pub fn confirmed_since(&self, at: Instant) -> Option<u64> {
            self.confirmed_since_nanos(duration_nanos(
                at.saturating_duration_since(self.started_at),
            ))
        }

        fn confirmed_since_nanos(&self, at_nanos: u64) -> Option<u64> {
            let view = self.read_watermark_view()?;
            if !view.watermark_published || view.watermark_invalidated {
                return None;
            }
            let count = usize::try_from(view.confirmation_count)
                .unwrap_or(QUORUM_CONFIRMATIONS)
                .min(QUORUM_CONFIRMATIONS);
            let next = usize::try_from(view.confirmation_next).unwrap_or(0) % QUORUM_CONFIRMATIONS;
            (1..=count)
                .map(|back| {
                    view.confirmations[(next + QUORUM_CONFIRMATIONS - back) % QUORUM_CONFIRMATIONS]
                })
                .filter(|(_, started_nanos)| *started_nanos > at_nanos)
                .map(|(committed_index, _)| committed_index)
                .min()
        }

        /// Whether a captured proof may still be served under.
        ///
        /// Deliberately shaped after `BoundedReplicaPermit::remains_valid_at`,
        /// because it is answering the same question about the same kind of
        /// capability. Two differences, both intended:
        ///
        /// - the apply-lag budget is not consulted, which is the entire point:
        ///   this proof is being retained *because* apply is behind, and the
        ///   bounded-replica read path — which does need freshness — is
        ///   untouched and still refuses on lag. The applied views of
        ///   playback-start E1 (`store/applied_view.rs`: settings and
        ///   media-session routes, beside `CatalogueReader`) do read under
        ///   this proof: their answer is as new as a commit index a quorum
        ///   confirmed within one lease, the lag behind the newest watermark
        ///   is not bounded, and a fact this process already holds is
        ///   protected by the view's floor (`confirmed_since`), not by lag;
        /// - the committed index may have advanced past the captured one,
        ///   since a newer watermark arriving is the ordinary cause of this
        ///   path, but it may never have gone backwards.
        ///
        /// Everything else is a hard drop: the original deadline, an explicit
        /// invalidation, a term or leader or epoch that no longer matches the
        /// generation this proof was issued in, a local sample that has gone
        /// stale, or a node that no longer knows its leader.
        pub fn serving_proof_remains_valid(&self, proof: &ServingProof) -> bool {
            let elapsed = self.started_at.elapsed();
            self.serving_proof_remains_valid_at(proof, elapsed.as_secs(), duration_nanos(elapsed))
        }

        fn serving_proof_remains_valid_at(
            &self,
            proof: &ServingProof,
            elapsed_seconds: u64,
            elapsed_nanos: u64,
        ) -> bool {
            // The original anchor, and the only deadline this proof has. It is
            // never rewritten, so a catch-up cannot restamp it and a newer
            // watermark cannot extend it. The window this opens is therefore
            // strictly no longer than the one the proof already had, and
            // strictly shorter than the one the newer proof would have
            // granted — an isolated node still loses authority at exactly the
            // moment it loses it today.
            if elapsed_nanos.saturating_sub(proof.started_nanos)
                >= duration_nanos(QUORUM_WATERMARK_LEASE)
            {
                return false;
            }
            // Any lag is admissible for this question, so the budget is
            // saturated rather than zero. Freshness, binding, invalidation and
            // generation are all still enforced inside.
            //
            // Two consequences of reusing that function, both wanted. It also
            // requires the *current* watermark to be inside its own lease,
            // which costs nothing — a retained anchor is never later than the
            // current one, so it expires first — and it means an isolated node
            // loses authority at exactly the instant it loses it today. And it
            // requires the watermark source to speak this binary's local-read
            // protocol, so during a mixed-version window where the leader is
            // older this retention simply does not apply and the node falls
            // back to today's behaviour. Both are strictly closed directions.
            self.bounded_replica_state_at(elapsed_seconds, elapsed_nanos, u64::MAX)
                .is_some_and(|current| {
                    current.current_term == proof.term
                        && current.leader_id == proof.leader
                        && current.local_observation_epoch == proof.local_observation_epoch
                        && current.committed_index >= proof.committed_index
                })
        }

        fn bounded_replica_state_at(
            &self,
            elapsed_seconds: u64,
            elapsed_nanos: u64,
            max_apply_lag_entries: u64,
        ) -> Option<BoundedReplicaState> {
            let view = self.read_watermark_view()?;
            let watermark_live = elapsed_nanos.saturating_sub(view.watermark_started_nanos)
                < duration_nanos(QUORUM_WATERMARK_LEASE);
            let apply_lag_entries = view.committed_index.saturating_sub(view.applied_index);
            (view.bound_to_current_generation(elapsed_seconds)
                && watermark_live
                && apply_lag_entries <= max_apply_lag_entries)
                .then_some(BoundedReplicaState {
                    current_term: view.current_term,
                    leader_id: view.leader_id,
                    committed_index: view.committed_index,
                    applied_index: view.applied_index,
                    local_observation_epoch: view.local_observation_epoch,
                    watermark_started_nanos: view.watermark_started_nanos,
                })
        }

        #[cfg(test)]
        fn snapshot_at(&self, elapsed: u64) -> PassiveRaftMetricsView {
            self.snapshot_at_times(elapsed, elapsed.saturating_mul(1_000_000_000))
        }

        fn snapshot_at_times(
            &self,
            elapsed_seconds: u64,
            elapsed_nanos: u64,
        ) -> PassiveRaftMetricsView {
            loop {
                let before = self.inner.sequence.load(Ordering::Acquire);
                if before & 1 != 0 {
                    std::hint::spin_loop();
                    continue;
                }
                let published = self.inner.published.load(Ordering::Relaxed);
                let sampled_elapsed = self.inner.sampled_elapsed.load(Ordering::Relaxed);
                let current_term = self.inner.current_term.load(Ordering::Relaxed);
                let last_applied_present = self.inner.last_applied_present.load(Ordering::Relaxed);
                let last_applied_index = self.inner.last_applied_index.load(Ordering::Relaxed);
                let leader_known = self.inner.leader_known.load(Ordering::Relaxed);
                let is_leader = self.inner.is_leader.load(Ordering::Relaxed);
                let errors = self.inner.errors.load(Ordering::Relaxed);
                let leader_changes = self.inner.leader_changes.load(Ordering::Relaxed);
                let current_leader_present =
                    self.inner.current_leader_present.load(Ordering::Relaxed);
                let current_leader = self.inner.current_leader.load(Ordering::Relaxed);
                let local_observation_epoch =
                    self.inner.local_observation_epoch.load(Ordering::Relaxed);
                let watermark_published = self.inner.watermark_published.load(Ordering::Relaxed);
                let watermark_term = self.inner.watermark_term.load(Ordering::Relaxed);
                let watermark_leader = self.inner.watermark_leader.load(Ordering::Relaxed);
                let watermark_committed_index =
                    self.inner.watermark_committed_index.load(Ordering::Relaxed);
                let watermark_local_read_protocol_version = self
                    .inner
                    .watermark_local_read_protocol_version
                    .load(Ordering::Relaxed);
                let watermark_started_nanos =
                    self.inner.watermark_started_nanos.load(Ordering::Relaxed);
                let watermark_local_epoch =
                    self.inner.watermark_local_epoch.load(Ordering::Relaxed);
                let watermark_errors = self.inner.watermark_errors.load(Ordering::Relaxed);
                let watermark_invalidated =
                    self.inner.watermark_invalidated.load(Ordering::Relaxed);
                let state_machine_bytes_present = self
                    .inner
                    .state_machine_bytes_present
                    .load(Ordering::Relaxed);
                let state_machine_db_bytes =
                    self.inner.state_machine_db_bytes.load(Ordering::Relaxed);
                let state_machine_wal_bytes =
                    self.inner.state_machine_wal_bytes.load(Ordering::Relaxed);
                let state_machine_snapshots_bytes = self
                    .inner
                    .state_machine_snapshots_bytes
                    .load(Ordering::Relaxed);
                let state_machine_logs_bytes =
                    self.inner.state_machine_logs_bytes.load(Ordering::Relaxed);
                let after = self.inner.sequence.load(Ordering::Acquire);
                if before == after {
                    let age_seconds =
                        published.then(|| elapsed_seconds.saturating_sub(sampled_elapsed));
                    let local_valid =
                        age_seconds.is_some_and(|age| age <= PASSIVE_METRICS_FRESHNESS_SECS);
                    let watermark_age_nanos = watermark_published
                        .then(|| elapsed_nanos.saturating_sub(watermark_started_nanos));
                    let local_binding_valid = !self.watermark_requires_local_binding
                        || (published
                            && local_valid
                            && last_applied_present
                            && leader_known
                            && current_leader_present
                            && current_term == watermark_term
                            && current_leader == watermark_leader
                            && local_observation_epoch == watermark_local_epoch);
                    let watermark_valid = self.watermark_source
                        && watermark_age_nanos
                            .is_some_and(|age| age < duration_nanos(QUORUM_WATERMARK_LEASE))
                        && !watermark_invalidated
                        && local_binding_valid;
                    let apply_lag_entries = (watermark_valid
                        && self.watermark_requires_local_binding
                        && last_applied_present)
                        .then(|| watermark_committed_index.saturating_sub(last_applied_index));
                    return PassiveRaftMetricsView {
                        local_source: self.local_source,
                        sample: published.then_some(PassiveRaftSample {
                            node_id: self.inner.node_id.load(Ordering::Relaxed),
                            current_term,
                            leader_id: current_leader_present.then_some(current_leader),
                            last_applied_index: last_applied_present.then_some(last_applied_index),
                            leader_known,
                            is_leader,
                        }),
                        age_seconds,
                        valid: local_valid,
                        errors,
                        leader_changes,
                        watermark_source: self.watermark_source,
                        watermark_requires_local_binding: self.watermark_requires_local_binding,
                        watermark: watermark_published.then_some(QuorumWatermarkSample {
                            committed_index: watermark_committed_index,
                            apply_lag_entries,
                        }),
                        watermark_age_millis: watermark_age_nanos.map(|age| age / 1_000_000),
                        watermark_valid,
                        watermark_local_reads_supported: watermark_published
                            && watermark_local_read_protocol_version
                                == hiqlite::DB_LOCAL_READ_PROTOCOL_VERSION,
                        watermark_errors,
                        snapshot_metrics: self
                            .snapshot_metrics
                            .map(|metrics| metrics.snapshot().into()),
                        state_machine_bytes: state_machine_bytes_present.then_some(
                            StateMachineBytes {
                                db: state_machine_db_bytes,
                                wal: state_machine_wal_bytes,
                                snapshots: state_machine_snapshots_bytes,
                                logs: state_machine_logs_bytes,
                            },
                        ),
                    };
                }
            }
        }

        fn publish(&self, source: &LocalDbRaftSnapshot) -> bool {
            self.publish_at(source, self.started_at.elapsed().as_secs())
        }

        fn publish_at(&self, source: &LocalDbRaftSnapshot, elapsed: u64) -> bool {
            if !source.running {
                self.record_error();
                return false;
            }
            if self.inner.published.load(Ordering::Acquire) {
                let prior_term = self.inner.current_term.load(Ordering::Relaxed);
                let prior_applied = self
                    .inner
                    .last_applied_present
                    .load(Ordering::Relaxed)
                    .then(|| self.inner.last_applied_index.load(Ordering::Relaxed));
                let regressed = source.current_term < prior_term
                    || (prior_applied.is_some() && source.last_applied_index.is_none())
                    || matches!(
                        (prior_applied, source.last_applied_index),
                        (Some(prior), Some(current)) if current < prior
                    );
                if regressed {
                    self.record_error();
                    return false;
                }
            }

            let sequence = self.begin_write();
            let was_published = self.inner.published.load(Ordering::Relaxed);
            let prior_leader = self
                .inner
                .current_leader_present
                .load(Ordering::Relaxed)
                .then(|| self.inner.current_leader.load(Ordering::Relaxed));
            let observation_changed = !was_published
                || source.current_term != self.inner.current_term.load(Ordering::Relaxed)
                || source.current_leader != prior_leader;
            if observation_changed {
                saturating_increment(&self.inner.local_observation_epoch);
            }
            if observation_changed && self.inner.watermark_published.load(Ordering::Relaxed) {
                self.inner
                    .watermark_invalidated
                    .store(true, Ordering::Relaxed);
                self.clear_confirmations();
            }
            if let Some(leader) = source.current_leader {
                if self
                    .inner
                    .last_known_leader_present
                    .swap(true, Ordering::Relaxed)
                {
                    let previous = self.inner.last_known_leader.swap(leader, Ordering::Relaxed);
                    if previous != leader {
                        saturating_increment(&self.inner.leader_changes);
                    }
                } else {
                    self.inner
                        .last_known_leader
                        .store(leader, Ordering::Relaxed);
                }
            }
            self.inner
                .current_term
                .store(source.current_term, Ordering::Relaxed);
            self.inner.node_id.store(source.node_id, Ordering::Relaxed);
            self.inner
                .current_leader_present
                .store(source.current_leader.is_some(), Ordering::Relaxed);
            self.inner
                .current_leader
                .store(source.current_leader.unwrap_or_default(), Ordering::Relaxed);
            self.inner
                .last_applied_present
                .store(source.last_applied_index.is_some(), Ordering::Relaxed);
            self.inner.last_applied_index.store(
                source.last_applied_index.unwrap_or_default(),
                Ordering::Relaxed,
            );
            self.inner
                .leader_known
                .store(source.current_leader.is_some(), Ordering::Relaxed);
            self.inner.is_leader.store(
                source.current_leader == Some(source.node_id),
                Ordering::Relaxed,
            );
            self.inner.sampled_elapsed.store(elapsed, Ordering::Relaxed);
            self.inner.published.store(true, Ordering::Relaxed);
            self.end_write(sequence);
            true
        }

        fn record_error(&self) {
            let sequence = self.begin_write();
            saturating_increment(&self.inner.errors);
            self.inner
                .watermark_invalidated
                .store(true, Ordering::Relaxed);
            self.clear_confirmations();
            self.end_write(sequence);
        }

        /// Forget every kept confirmation. Called inside a write section.
        fn clear_confirmations(&self) {
            self.inner.confirmation_count.store(0, Ordering::Relaxed);
        }

        /// Keep one accepted confirmation. Called inside a write section, after
        /// the watermark fields hold its generation. Returns whether a full
        /// ring had to drop an entry that was still live; the caller reports
        /// that only once the write section has ended, because nothing that
        /// can panic or block belongs between `begin_write` and `end_write`.
        fn append_confirmation(
            &self,
            committed_index: u64,
            started_nanos: u64,
            elapsed_nanos: u64,
        ) -> bool {
            let count = usize::try_from(self.inner.confirmation_count.load(Ordering::Relaxed))
                .unwrap_or(QUORUM_CONFIRMATIONS)
                .min(QUORUM_CONFIRMATIONS);
            let next = usize::try_from(self.inner.confirmation_next.load(Ordering::Relaxed))
                .unwrap_or(0)
                % QUORUM_CONFIRMATIONS;
            let slot = &self.inner.confirmations[next];
            // When the ring is full, `next` holds the oldest entry. The
            // sampler's spacing (see `QUORUM_CONFIRMATIONS`) means it has
            // always expired by now; if it had not, dropping it only loses
            // eligibility (fails closed).
            let dropped_live = count >= QUORUM_CONFIRMATIONS
                && elapsed_nanos.saturating_sub(slot.started_nanos.load(Ordering::Relaxed))
                    < duration_nanos(QUORUM_WATERMARK_LEASE);
            slot.committed_index
                .store(committed_index, Ordering::Relaxed);
            slot.started_nanos.store(started_nanos, Ordering::Relaxed);
            self.inner.confirmation_next.store(
                u64::try_from((next + 1) % QUORUM_CONFIRMATIONS).unwrap_or(0),
                Ordering::Relaxed,
            );
            self.inner.confirmation_count.store(
                u64::try_from((count + 1).min(QUORUM_CONFIRMATIONS)).unwrap_or(u64::MAX),
                Ordering::Relaxed,
            );
            dropped_live
        }

        /// Report a live confirmation a full ring dropped. Outside any write
        /// section: readers are never left spinning on an odd sequence.
        fn report_dropped_live_confirmation(&self) {
            if self
                .inner
                .confirmations_dropped_live
                .fetch_add(1, Ordering::Relaxed)
                == 0
            {
                tracing::error!(
                    capacity = QUORUM_CONFIRMATIONS,
                    "a full quorum confirmation ring dropped a confirmation that was still \
                     inside its lease; that confirmation no longer proves serving authority. \
                     The sampler is confirming faster than the ring was sized for"
                );
            }
        }

        fn elapsed_nanos(&self) -> u64 {
            duration_nanos(self.started_at.elapsed())
        }

        fn publish_watermark(&self, source: DbQuorumWatermark, started_nanos: u64) -> bool {
            self.publish_watermark_at(source, started_nanos, self.elapsed_nanos())
        }

        fn publish_watermark_at(
            &self,
            source: DbQuorumWatermark,
            started_nanos: u64,
            elapsed_nanos: u64,
        ) -> bool {
            let sequence = self.begin_write();
            let expired = elapsed_nanos.saturating_sub(started_nanos)
                >= duration_nanos(QUORUM_WATERMARK_LEASE);
            let local_matches = !self.watermark_requires_local_binding
                || (self.inner.published.load(Ordering::Relaxed)
                    && self.inner.leader_known.load(Ordering::Relaxed)
                    && self.inner.current_leader_present.load(Ordering::Relaxed)
                    && self.inner.current_term.load(Ordering::Relaxed) == source.term
                    && self.inner.current_leader.load(Ordering::Relaxed) == source.leader_id);
            let prior_published = self.inner.watermark_published.load(Ordering::Relaxed);
            let prior_term = self.inner.watermark_term.load(Ordering::Relaxed);
            let prior_leader = self.inner.watermark_leader.load(Ordering::Relaxed);
            let successor_or_conflicting_generation = prior_published
                && (source.term > prior_term
                    || (source.term == prior_term && source.leader_id != prior_leader));
            let regressed = prior_published
                && (source.term < prior_term
                    || source.committed_index
                        < self.inner.watermark_committed_index.load(Ordering::Relaxed)
                    || (source.term == prior_term && source.leader_id != prior_leader));
            if expired || !local_matches || regressed {
                saturating_increment(&self.inner.watermark_errors);
                if successor_or_conflicting_generation {
                    self.inner
                        .watermark_invalidated
                        .store(true, Ordering::Relaxed);
                }
                if successor_or_conflicting_generation || regressed {
                    self.clear_confirmations();
                }
                self.end_write(sequence);
                return false;
            }
            // A confirmation joins the kept ones only inside the generation
            // they were all issued in; anything else starts the ring again.
            let local_epoch = self.inner.local_observation_epoch.load(Ordering::Relaxed);
            let same_generation = prior_published
                && !self.inner.watermark_invalidated.load(Ordering::Relaxed)
                && source.term == prior_term
                && source.leader_id == prior_leader
                && source.local_read_protocol_version
                    == self
                        .inner
                        .watermark_local_read_protocol_version
                        .load(Ordering::Relaxed)
                && local_epoch == self.inner.watermark_local_epoch.load(Ordering::Relaxed);
            if !same_generation {
                self.clear_confirmations();
            }
            self.inner
                .watermark_term
                .store(source.term, Ordering::Relaxed);
            self.inner
                .watermark_leader
                .store(source.leader_id, Ordering::Relaxed);
            self.inner
                .watermark_committed_index
                .store(source.committed_index, Ordering::Relaxed);
            self.inner
                .watermark_local_read_protocol_version
                .store(source.local_read_protocol_version, Ordering::Relaxed);
            self.inner
                .watermark_started_nanos
                .store(started_nanos, Ordering::Relaxed);
            self.inner.watermark_local_epoch.store(
                self.inner.local_observation_epoch.load(Ordering::Relaxed),
                Ordering::Relaxed,
            );
            self.inner
                .watermark_invalidated
                .store(false, Ordering::Relaxed);
            self.inner
                .watermark_published
                .store(true, Ordering::Relaxed);
            let dropped_live =
                self.append_confirmation(source.committed_index, started_nanos, elapsed_nanos);
            self.end_write(sequence);
            if dropped_live {
                self.report_dropped_live_confirmation();
            }
            true
        }

        fn record_watermark_error(&self) {
            let sequence = self.begin_write();
            saturating_increment(&self.inner.watermark_errors);
            self.end_write(sequence);
        }

        fn begin_write(&self) -> u64 {
            loop {
                let current = self.inner.sequence.load(Ordering::Acquire);
                if current & 1 == 0
                    && self
                        .inner
                        .sequence
                        .compare_exchange(
                            current,
                            current.wrapping_add(1),
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_ok()
                {
                    return current;
                }
                std::hint::spin_loop();
            }
        }

        fn end_write(&self, sequence: u64) {
            self.inner
                .sequence
                .store(sequence.wrapping_add(2), Ordering::Release);
        }
    }

    fn saturating_increment(value: &AtomicU64) {
        let _ = value.try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            Some(current.saturating_add(1))
        });
    }

    fn duration_nanos(duration: Duration) -> u64 {
        u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
    }

    fn state_machine_bytes(data_dir: &Path, filename: &str) -> std::io::Result<StateMachineBytes> {
        let state_machine = data_dir.join("state_machine");
        let database = state_machine.join("db").join(filename);
        let wal = database.with_file_name(format!("{filename}-wal"));
        Ok(StateMachineBytes {
            db: regular_file_bytes(&database)?,
            wal: regular_file_bytes(&wal)?,
            snapshots: directory_bytes(&state_machine.join("snapshots"))?,
            logs: directory_bytes(&data_dir.join("logs"))?,
        })
    }

    fn regular_file_bytes(path: &Path) -> std::io::Result<u64> {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_file() => Ok(metadata.len()),
            Ok(_) => Ok(0),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(error),
        }
    }

    fn directory_bytes(path: &Path) -> std::io::Result<u64> {
        let entries = match std::fs::read_dir(path) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error),
        };
        let mut bytes = 0_u64;
        for entry in entries {
            let entry = entry?;
            let file_type = entry.file_type()?;
            if file_type.is_file() {
                bytes = bytes.saturating_add(entry.metadata()?.len());
            } else if file_type.is_dir() {
                bytes = bytes.saturating_add(directory_bytes(&entry.path())?);
            }
        }
        Ok(bytes)
    }

    #[async_trait::async_trait]
    trait PassiveRaftSource: Send {
        fn snapshot(&self) -> LocalDbRaftSnapshot;
        async fn wait_for_change(&mut self) -> bool;
    }

    #[async_trait::async_trait]
    impl PassiveRaftSource for LocalDbRaftMetrics {
        fn snapshot(&self) -> LocalDbRaftSnapshot {
            LocalDbRaftMetrics::snapshot(self)
        }

        async fn wait_for_change(&mut self) -> bool {
            LocalDbRaftMetrics::wait_for_change(self).await
        }
    }

    #[async_trait::async_trait]
    trait QuorumWatermarkSource: Send + Sync {
        async fn sample(&self) -> Result<DbQuorumWatermark, hiqlite::Error>;
    }

    /// The serving fence's 2 Hz quorum read, counted like every other
    /// replicated operation (`authority_read`, background, label
    /// `quorum_watermark_sampler`). The counted call only times and delegates:
    /// the sampler's period, timeout and error handling are its own.
    #[async_trait::async_trait]
    impl QuorumWatermarkSource for crate::store::CountedClient {
        async fn sample(&self) -> Result<DbQuorumWatermark, hiqlite::Error> {
            self.db_quorum_watermark("quorum_watermark_sampler").await
        }
    }

    // Free-form errors may contain endpoints or credentials. Retain the actual
    // enum class and a fixed safe reason rather than copying their payloads.
    fn quorum_error_detail(error: &hiqlite::Error) -> (&'static str, &'static str) {
        match error {
            hiqlite::Error::Connect(_) => ("connect", "leader connection failed"),
            hiqlite::Error::CheckIsLeaderError(_) | hiqlite::Error::LeaderChange(_) => {
                ("leader", "leader confirmation failed")
            }
            hiqlite::Error::RaftError(_) | hiqlite::Error::RaftErrorFatal(_) => {
                ("raft", "raft confirmation failed")
            }
            hiqlite::Error::Channel(_) => ("channel", "local request channel failed"),
            hiqlite::Error::Request(_) => ("request", "leader request failed"),
            hiqlite::Error::Timeout(_) => ("source_timeout", "leader request deadline elapsed"),
            hiqlite::Error::Token(_) | hiqlite::Error::Unauthorized(_) => {
                ("authorization", "leader request authorization failed")
            }
            hiqlite::Error::WebSocket(_) => ("websocket", "leader transport failed"),
            _ => ("other", "quorum source returned an unclassified error"),
        }
    }

    async fn run_quorum_watermark_loop<S, F>(
        source: S,
        metrics: PassiveRaftMetrics,
        shutdown: F,
        initial_delay: Duration,
        refresh_period: Duration,
        request_timeout: Duration,
    ) where
        S: QuorumWatermarkSource,
        F: Future<Output = ()> + Send,
    {
        tokio::pin!(shutdown);
        if !initial_delay.is_zero() {
            tokio::select! {
                biased;
                _ = &mut shutdown => return,
                _ = tokio::time::sleep(initial_delay) => {}
            }
        }
        let mut refresh = tokio::time::interval(refresh_period);
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut failed_since: Option<Instant> = None;
        let mut last_warning: Option<Instant> = None;
        let mut suppressed = 0_u64;
        let mut last_failure = None;
        loop {
            let scheduled = tokio::select! {
                biased;
                _ = &mut shutdown => return,
                scheduled = refresh.tick() => scheduled,
            };
            let late = tokio::time::Instant::now().saturating_duration_since(scheduled);
            let attempt_seq =
                metrics.begin_quorum_attempt(u64::try_from(late.as_millis()).unwrap_or(u64::MAX));
            let started_nanos = metrics.quorum_attempt().started_nanos;
            let result = tokio::select! {
                biased;
                _ = &mut shutdown => {
                    metrics.finish_quorum_attempt("cancelled", None);
                    return;
                },
                result = tokio::time::timeout(request_timeout, source.sample()) => result,
            };
            let mut error_detail = None;
            let outcome = match result {
                Ok(Ok(watermark)) => {
                    if metrics.publish_watermark(watermark, started_nanos) {
                        "accepted"
                    } else {
                        "proof_rejected"
                    }
                }
                Ok(Err(error)) => {
                    error_detail = Some(quorum_error_detail(&error));
                    metrics.record_watermark_error();
                    "source_error"
                }
                Err(_) => {
                    metrics.record_watermark_error();
                    "timeout"
                }
            };
            metrics.finish_quorum_attempt(outcome, error_detail);
            if outcome == "accepted" {
                if let Some(since) = failed_since.take() {
                    tracing::warn!(
                        attempt_seq,
                        outage_ms = since.elapsed().as_millis() as u64,
                        suppressed,
                        "quorum watermark sampling recovered"
                    );
                }
                suppressed = 0;
                last_warning = None;
                last_failure = None;
            } else {
                failed_since.get_or_insert_with(Instant::now);
                let failure = (outcome, error_detail.map(|(category, _)| category));
                if last_failure != Some(failure)
                    || last_warning.is_none_or(|at| at.elapsed() >= Duration::from_secs(10))
                {
                    tracing::warn!(attempt_seq, outcome, attempt = ?metrics.quorum_attempt(),
                        suppressed, "quorum watermark sample failed");
                    last_warning = Some(Instant::now());
                    last_failure = Some(failure);
                    suppressed = 0;
                } else {
                    suppressed = suppressed.saturating_add(1);
                }
            }
        }
    }

    async fn run_passive_metrics_loop<S, F>(
        mut source: S,
        metrics: PassiveRaftMetrics,
        shutdown: F,
        refresh_period: Duration,
    ) where
        S: PassiveRaftSource,
        F: Future<Output = ()> + Send,
    {
        if let Err(error) = metrics.sample_state_machine_bytes() {
            tracing::debug!(%error, "local Raft state-machine size sample failed");
        }
        let initial = source.snapshot();
        if !metrics.publish(&initial) {
            return;
        }
        let mut refresh = tokio::time::interval(refresh_period);
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        refresh.tick().await;
        tokio::pin!(shutdown);
        loop {
            let refresh_sizes = tokio::select! {
                biased;
                _ = &mut shutdown => return,
                changed = source.wait_for_change() => {
                    if !changed {
                        metrics.record_error();
                        return;
                    }
                    false
                }
                _ = refresh.tick() => true,
            };
            if refresh_sizes {
                if let Err(error) = metrics.sample_state_machine_bytes() {
                    tracing::debug!(%error, "local Raft state-machine size sample failed");
                }
            }
            let sample = source.snapshot();
            if !metrics.publish(&sample) {
                tracing::warn!(
                    current_term = sample.current_term,
                    last_applied_index = sample.last_applied_index,
                    "stopping passive metrics after an invalid local Raft observation"
                );
                return;
            }
        }
    }

    /// Live status reader kept beside the selected store in daemon state.
    #[derive(Clone)]
    pub struct ReplicationMonitor {
        backend: ReplicationBackend,
        client: Option<Client>,
        local_metrics: Option<LocalDbRaftMetrics>,
        wal_status: Option<hiqlite::WalStatusHandle>,
        passive_metrics: PassiveRaftMetrics,
        local_transport: Option<LocalSnapshotTransportStatus>,
        /// The newest remembered status and the read sequence that produced it.
        previous: Arc<Mutex<Option<(u64, ReplicationStatus)>>>,
        /// What the latest read on a leader saw of each other voter.
        peers: PeerMemorySlot,
        reads: Arc<AtomicU64>,
    }

    impl ReplicationMonitor {
        /// A local SQLite install: truthful single-node status, never "synced".
        #[must_use]
        pub fn sqlite() -> Self {
            Self {
                backend: ReplicationBackend::Sqlite,
                client: None,
                local_metrics: None,
                wal_status: None,
                passive_metrics: PassiveRaftMetrics::new(false),
                local_transport: None,
                previous: Arc::new(Mutex::new(None)),
                peers: PeerMemorySlot::default(),
                reads: Arc::new(AtomicU64::new(0)),
            }
        }

        /// Monitor a local Hiqlite voter through the same client the Store uses.
        #[must_use]
        pub fn replicated(
            client: Client,
            data_dir: impl Into<PathBuf>,
            filename: impl Into<String>,
        ) -> Self {
            let local_metrics = client.local_db_raft_metrics().ok();
            let snapshot_metrics = client.local_db_snapshot_metrics().ok();
            let wal_status = client.local_db_wal_status().ok();
            let local_transport = client.local_snapshot_transport_status().ok();
            let passive_metrics = PassiveRaftMetrics::new(local_metrics.is_some())
                .with_snapshot_metrics(snapshot_metrics)
                .with_state_machine_path(data_dir.into(), filename);
            Self {
                backend: ReplicationBackend::Replicated,
                client: Some(client),
                local_metrics,
                wal_status,
                passive_metrics,
                local_transport,
                previous: Arc::new(Mutex::new(None)),
                peers: PeerMemorySlot::default(),
                reads: Arc::new(AtomicU64::new(0)),
            }
        }

        /// Monitor a distinct serving process through a remote Hiqlite
        /// client. Unlike the daemon's embedded-voter path this publishes only
        /// a bounded quorum authority lease. It has no local applied-index
        /// source, cannot claim apply lag, and is ineligible for bounded local
        /// replica reads.
        #[must_use]
        pub fn replicated_remote(client: Client) -> Self {
            Self {
                backend: ReplicationBackend::Replicated,
                client: Some(client),
                local_metrics: None,
                wal_status: None,
                passive_metrics: PassiveRaftMetrics::remote_authority(),
                local_transport: None,
                previous: Arc::new(Mutex::new(None)),
                peers: PeerMemorySlot::default(),
                reads: Arc::new(AtomicU64::new(0)),
            }
        }

        /// Store-free metrics handle suitable for unauthenticated scrapes.
        #[must_use]
        pub fn metrics_handle(&self) -> PassiveRaftMetrics {
            self.passive_metrics.clone()
        }

        /// Copy the process-local live WAL snapshot without filesystem IO.
        #[must_use]
        pub fn wal_status_snapshot(&self) -> Option<hiqlite::WalStatusSnapshot> {
            self.wal_status
                .as_ref()
                .map(hiqlite::WalStatusHandle::snapshot)
        }

        /// Copy the embedded node's bounded process-local snapshot transport
        /// observations without Store, filesystem, or network IO.
        #[must_use]
        pub fn transport_status_snapshot(&self) -> Option<SnapshotTransportStatus> {
            self.local_transport
                .as_ref()
                .map(LocalSnapshotTransportStatus::snapshot)
        }

        /// Read a peer's node-owned transport status through the authenticated
        /// private Hiqlite listener. This remains available when the peer's
        /// public daemon listener is intentionally closed during recovery.
        pub async fn peer_transport_status(
            &self,
            peer_node_id: u64,
        ) -> Result<Option<SnapshotTransportStatus>, String> {
            let client = self
                .client
                .as_ref()
                .ok_or_else(|| "peer transport status requires replicated storage".to_owned())?;
            client
                .snapshot_transport_status_sqlite(peer_node_id)
                .await
                .map_err(|error| error.to_string())
        }

        /// Keep the atomics-only metrics projection fresh from the local Raft
        /// watch. Changes publish immediately; the periodic refresh keeps an
        /// idle healthy cluster from looking stale.
        pub async fn passive_metrics_loop<F>(self, shutdown: F)
        where
            F: Future<Output = ()> + Send,
        {
            let Some(client) = self.client.clone() else {
                return;
            };
            if self
                .passive_metrics
                .inner
                .sampler_started
                .swap(true, Ordering::AcqRel)
            {
                return;
            }
            let stagger_slot = self
                .local_metrics
                .as_ref()
                .map_or(0, |watch| watch.snapshot().node_id.saturating_sub(1) % 5);
            let node_stagger = Duration::from_millis(stagger_slot.saturating_mul(75));
            let local_metrics = self.local_metrics.clone();
            let local_passive = self.passive_metrics.clone();
            let watermark_passive = self.passive_metrics;
            let local_loop = async move {
                if let Some(watch) = local_metrics {
                    run_passive_metrics_loop(
                        watch,
                        local_passive,
                        std::future::pending(),
                        PASSIVE_METRICS_REFRESH,
                    )
                    .await;
                } else {
                    std::future::pending::<()>().await;
                }
            };
            let watermark_loop = run_quorum_watermark_loop(
                crate::store::CountedClient::outside_membership(client),
                watermark_passive,
                std::future::pending(),
                node_stagger,
                QUORUM_WATERMARK_REFRESH,
                QUORUM_WATERMARK_TIMEOUT,
            );
            tokio::pin!(shutdown, local_loop, watermark_loop);
            tokio::select! {
                biased;
                _ = &mut shutdown => {}
                _ = &mut local_loop => {}
                _ = &mut watermark_loop => {}
            }
        }

        /// Read the current projection without changing membership or durable data.
        pub async fn status(&self) -> ReplicationStatus {
            let checked_at = unix_seconds();
            if self.backend == ReplicationBackend::Sqlite {
                return ReplicationStatus::single_node(checked_at);
            }

            let read = self.reads.fetch_add(1, Ordering::Relaxed);
            let previous = self.previous();
            let client = self
                .client
                .as_ref()
                .expect("replicated monitor must carry a client");
            let status = match client.metrics_db().await {
                Ok(metrics) => {
                    let metrics = settle_own_writes(client, metrics, &self.peers, read).await;
                    // Date the observation after the settle it describes.
                    let checked_at = unix_seconds();
                    let voter_ids = metrics
                        .membership_config
                        .voter_ids()
                        .collect::<BTreeSet<_>>();
                    let peer_matched_indexes = metrics.replication.as_ref().map(|replication| {
                        replication
                            .iter()
                            // Learner catch-up is reported per node by the
                            // membership projection. It must never make the
                            // voter replication status claim that quorum
                            // redundancy is degraded.
                            .filter(|(node_id, _)| {
                                **node_id != metrics.id && voter_ids.contains(node_id)
                            })
                            .map(|(_, applied)| applied.as_ref().map(|log| log.index))
                            .collect()
                    });
                    let observation = ReplicationObservation {
                        running: metrics.running_state.is_ok(),
                        leader_known: metrics.current_leader.is_some(),
                        voter_count: voter_ids.len(),
                        last_log_index: metrics.last_log_index,
                        last_applied_term: metrics
                            .last_applied
                            .as_ref()
                            .map(|log| log.leader_id.term),
                        last_applied_index: metrics.last_applied.as_ref().map(|log| log.index),
                        peer_matched_indexes,
                    };
                    classify_replicated(&observation, previous.as_ref(), checked_at)
                }
                Err(error) => {
                    tracing::warn!(%error, "reading replicated-store status failed");
                    unavailable(previous.as_ref(), checked_at)
                }
            };
            self.remember(read, status.clone());
            status
        }

        fn previous(&self) -> Option<ReplicationStatus> {
            self.previous
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .map(|(_, status)| status.clone())
        }

        /// Concurrent reads can finish out of order now that a read may wait
        /// to settle; a read that started earlier never replaces a later one.
        fn remember(&self, read: u64, status: ReplicationStatus) {
            let mut previous = self
                .previous
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if previous.as_ref().is_none_or(|(newer, _)| *newer < read) {
                *previous = Some((read, status));
            }
        }
    }

    /// What one read saw of the other voters, in the term it read.
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct PeerMemory {
        read: u64,
        term: u64,
        /// The last entry that read covered.
        covered: Option<u64>,
        /// Each other voter, and whether it held every entry the read covered.
        caught_up: BTreeMap<u64, bool>,
    }

    impl PeerMemory {
        fn observe(read: u64, metrics: &hiqlite::DbRaftMetrics) -> Self {
            let covered = covered_index(
                metrics.last_log_index,
                metrics.last_applied.as_ref().map(|log| log.index),
            );
            Self {
                read,
                term: metrics.current_term,
                covered,
                caught_up: voter_peers(metrics)
                    .map(|(node_id, matched)| (node_id, matched >= covered))
                    .collect(),
            }
        }

        /// A voter keeps up when the previous read in this term saw it hold
        /// everything that read covered, or it has since caught up to that.
        /// A voter far behind, down or stalled does not, so it is reported at
        /// once instead of costing every read the settle wait. Nothing known
        /// of it in this term counts as keeping up.
        fn keeps_up(prior: Option<&Self>, term: u64, node_id: u64, matched: Option<u64>) -> bool {
            let Some(prior) = prior.filter(|prior| prior.term == term) else {
                return true;
            };
            prior
                .caught_up
                .get(&node_id)
                .is_none_or(|caught_up| *caught_up || matched >= prior.covered)
        }
    }

    /// Reads finish out of order; a read that began earlier never replaces a
    /// later one.
    #[derive(Clone, Default)]
    struct PeerMemorySlot(Arc<Mutex<Option<PeerMemory>>>);

    impl PeerMemorySlot {
        fn get(&self) -> Option<PeerMemory> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }

        fn store(&self, memory: PeerMemory) {
            let mut slot = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if slot.as_ref().is_none_or(|newer| newer.read < memory.read) {
                *slot = Some(memory);
            }
        }
    }

    /// Callers bound a status read (a roster preflight gives it
    /// `PEER_DIRECTORY_TIMEOUT`). A read dropped while it waits for voters
    /// still records them as not caught up, so the next read does not wait
    /// on a stalled voter again and time out the same way.
    struct PendingPeers<'a> {
        slot: &'a PeerMemorySlot,
        pending: Option<PeerMemory>,
    }

    impl Drop for PendingPeers<'_> {
        fn drop(&mut self) {
            if let Some(memory) = self.pending.take() {
                self.slot.store(memory);
            }
        }
    }

    /// The voters other than this leader, with the index each has matched.
    fn voter_peers(
        metrics: &hiqlite::DbRaftMetrics,
    ) -> impl Iterator<Item = (u64, Option<u64>)> + '_ {
        let voters = metrics
            .membership_config
            .voter_ids()
            .collect::<BTreeSet<_>>();
        metrics
            .replication
            .iter()
            .flatten()
            .filter(move |(node_id, _)| **node_id != metrics.id && voters.contains(*node_id))
            .map(|(node_id, matched)| (*node_id, matched.as_ref().map(|log| log.index)))
    }

    /// The last entry an observation covers: its log, but never past what
    /// this node has applied (see `settle_own_writes`).
    fn covered_index(last_log_index: Option<u64>, last_applied_index: Option<u64>) -> Option<u64> {
        match (last_log_index, last_applied_index) {
            (Some(log), Some(applied)) => Some(log.min(applied)),
            (_, applied) => applied,
        }
    }

    /// openraft answers a local write before it republishes `last_applied`,
    /// so a snapshot read during or just after a local write can hold entries
    /// the state machine is applying in that same Raft-core turn. On a leader
    /// the write also commits on a quorum while the remaining voters are still
    /// being sent the entry, and openraft publishes their match indexes after
    /// answering too.
    ///
    /// In sync therefore means: every entry the log held when the read began
    /// was applied here, and reached every voter that has been keeping up,
    /// within `REPLICATION_SETTLE`. Entries appended while waiting are not
    /// part of this observation: they neither extend the wait nor count as
    /// lag, and the next read settles them the same way. The settled
    /// snapshot's `last_log_index` is the entry it covers.
    ///
    /// Which voters keep up is decided by `PeerMemory::keeps_up`. A remote
    /// client, a stopped Raft, or lag that outlasts the bound keeps what was
    /// last observed, so real lag is still reported.
    async fn settle_own_writes(
        client: &Client,
        metrics: hiqlite::DbRaftMetrics,
        peers: &PeerMemorySlot,
        read: u64,
    ) -> hiqlite::DbRaftMetrics {
        let mut pending = PendingPeers {
            slot: peers,
            pending: None,
        };
        let settled =
            settle_through_snapshot(client, metrics, peers.get(), read, &mut pending).await;
        pending.pending = None;
        peers.store(PeerMemory::observe(read, &settled));
        settled
    }

    async fn settle_through_snapshot(
        client: &Client,
        metrics: hiqlite::DbRaftMetrics,
        prior: Option<PeerMemory>,
        read: u64,
        pending: &mut PendingPeers<'_>,
    ) -> hiqlite::DbRaftMetrics {
        let Some(target) = metrics.last_log_index else {
            return metrics;
        };
        if metrics.running_state.is_err() {
            return metrics;
        }
        let applied = move |metrics: &hiqlite::DbRaftMetrics| {
            metrics.last_applied.as_ref().map(|log| log.index) >= Some(target)
        };
        let in_flight = voter_peers(&metrics)
            .filter(|(node_id, matched)| {
                *matched < Some(target)
                    && PeerMemory::keeps_up(
                        prior.as_ref(),
                        metrics.current_term,
                        *node_id,
                        *matched,
                    )
            })
            .map(|(node_id, _)| node_id)
            .collect::<BTreeSet<_>>();
        // Should this read be dropped while it waits, every voter is measured
        // against the entry it was waiting for.
        let unsettled = PeerMemory {
            read,
            term: metrics.current_term,
            covered: Some(target),
            caught_up: voter_peers(&metrics)
                .map(|(node_id, matched)| (node_id, matched >= Some(target)))
                .collect(),
        };
        let reached = move |metrics: &hiqlite::DbRaftMetrics| {
            // A node that stopped leading has no peers of its own to wait on,
            // and a voter removed meanwhile is no longer this read's concern.
            metrics.replication.as_ref().is_none_or(|replication| {
                let voters = metrics
                    .membership_config
                    .voter_ids()
                    .collect::<BTreeSet<_>>();
                in_flight.iter().all(|node_id| {
                    !voters.contains(node_id)
                        || replication.get(node_id).is_some_and(|matched| {
                            matched.as_ref().map(|log| log.index) >= Some(target)
                        })
                })
            })
        };
        let cover = move |mut settled: hiqlite::DbRaftMetrics| {
            if settled.running_state.is_ok() {
                settled.last_log_index = Some(target);
            }
            settled
        };
        let deadline = tokio::time::Instant::now() + REPLICATION_SETTLE;
        let local = if applied(&metrics) {
            metrics
        } else {
            match client
                .wait_local_db_metrics(deadline, move |current| {
                    current.running_state.is_err() || applied(current)
                })
                .await
            {
                Ok(settled) => settled,
                Err(_) => return metrics,
            }
        };
        if local.running_state.is_err() {
            return local;
        }
        if reached(&local) {
            return cover(local);
        }
        pending.pending = Some(unsettled);
        match client
            .wait_local_db_metrics(deadline, |current| {
                current.running_state.is_err() || reached(current)
            })
            .await
        {
            Ok(settled) if settled.running_state.is_ok() => cover(settled),
            Ok(stopped) => stopped,
            // This node applied what the read covered. Report what the voters
            // hold now, so only those that missed the bound read as behind.
            // The re-read is a local watch clone, never a remote request.
            Err(hiqlite::Error::Timeout(_)) => match client.metrics_db().await {
                Ok(current) if current.running_state.is_ok() => cover(current),
                Ok(stopped) => stopped,
                Err(_) => cover(local),
            },
            // A remote client cannot wait: keep what it observed, unclamped.
            Err(_) => local,
        }
    }

    fn classify_replicated(
        observation: &ReplicationObservation,
        previous: Option<&ReplicationStatus>,
        checked_at: i64,
    ) -> ReplicationStatus {
        let clustered = observation.voter_count > 1;
        let two_voter_reconfiguration = observation.voter_count == 2;
        let local_lag = match (observation.last_log_index, observation.last_applied_index) {
            (Some(log), Some(applied)) => log.saturating_sub(applied),
            (Some(log), None) => log,
            _ => 0,
        };

        let expected_peers = observation.voter_count.saturating_sub(1);
        let mut unknown_peer = false;
        let mut peer_lag = 0_u64;
        if let Some(peers) = &observation.peer_matched_indexes {
            unknown_peer = peers.len() < expected_peers;
            if let Some(target) =
                covered_index(observation.last_log_index, observation.last_applied_index)
            {
                for applied in peers {
                    match applied {
                        Some(index) => peer_lag = peer_lag.max(target.saturating_sub(*index)),
                        None => unknown_peer = true,
                    }
                }
            }
        }

        // Once every voter was positively converged, the local applied-index
        // advance bounds how far behind a now-unreported peer could be. The peer
        // may have received unseen entries before disappearing, so this is a
        // conservative upper bound rather than a proven or exact peer index.
        let inferred_peer_lag = if unknown_peer {
            previous
                .and_then(|status| status.last_converged_index)
                .zip(observation.last_applied_index)
                .map_or(0, |(previous_index, current_index)| {
                    current_index.saturating_sub(previous_index)
                })
        } else {
            0
        };

        let degraded = !observation.running
            || !observation.leader_known
            || two_voter_reconfiguration
            || local_lag > 0
            || peer_lag > 0
            || (observation.peer_matched_indexes.is_some() && unknown_peer);
        let behind_by = local_lag.max(peer_lag).max(inferred_peer_lag);
        let last_converged_at = if degraded {
            previous.and_then(|status| status.last_converged_at)
        } else {
            Some(checked_at)
        };
        let last_converged_index = if degraded {
            previous.and_then(|status| status.last_converged_index)
        } else {
            // Peers were checked through the covered entry, not past it.
            covered_index(observation.last_log_index, observation.last_applied_index)
        };
        let explanation = if two_voter_reconfiguration {
            "Two voters are a degraded reconfiguration state, not supported HA. Keep both voters online and add a third before treating the cluster as redundant."
                .to_owned()
        } else if !degraded && clustered && observation.peer_matched_indexes.is_some() {
            "Watch progress is replicated; this node has applied the latest known change and every reporting peer has received it."
                .to_owned()
        } else if !degraded && clustered {
            "Watch progress is replicated; this node has applied every change sent by the leader. Replication status for the other nodes is visible on the leader."
                .to_owned()
        } else if !degraded {
            "Replicated storage is active, but this is currently a one-node cluster; there is no second node to sync with."
                .to_owned()
        } else if local_lag > 0 {
            "Watch progress replication is behind on this node. Keep it running while it catches up."
                .to_owned()
        } else if peer_lag > 0 || unknown_peer {
            "Watch progress replication is behind on one or more nodes. Keep the cluster online while it catches up."
                .to_owned()
        } else {
            "Replication status cannot be confirmed, so watch progress may not yet appear on every node."
                .to_owned()
        };

        ReplicationStatus {
            backend: ReplicationBackend::Replicated,
            health: if degraded {
                ReplicationHealth::Degraded
            } else {
                ReplicationHealth::InSync
            },
            clustered,
            last_applied_term: observation.last_applied_term,
            last_applied_index: observation.last_applied_index,
            behind_by: (behind_by > 0).then_some(behind_by),
            last_converged_at,
            last_converged_index,
            checked_at,
            explanation,
        }
    }

    fn unavailable(previous: Option<&ReplicationStatus>, checked_at: i64) -> ReplicationStatus {
        ReplicationStatus {
            backend: ReplicationBackend::Replicated,
            health: ReplicationHealth::Degraded,
            clustered: previous.is_some_and(|status| status.clustered),
            last_applied_term: previous.and_then(|status| status.last_applied_term),
            last_applied_index: previous.and_then(|status| status.last_applied_index),
            behind_by: previous.and_then(|status| status.behind_by),
            last_converged_at: previous.and_then(|status| status.last_converged_at),
            last_converged_index: previous.and_then(|status| status.last_converged_index),
            checked_at,
            explanation:
                "Replication status cannot be confirmed, so watch progress may not yet appear on every node."
                    .to_owned(),
        }
    }

    fn unix_seconds() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs() as i64)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn converged(voters: usize) -> ReplicationObservation {
            ReplicationObservation {
                running: true,
                leader_known: true,
                voter_count: voters,
                last_log_index: Some(42),
                last_applied_term: Some(7),
                last_applied_index: Some(42),
                peer_matched_indexes: (voters > 1).then(|| vec![Some(42); voters - 1]),
            }
        }

        fn local_sample(
            current_term: u64,
            last_applied_index: Option<u64>,
            current_leader: Option<u64>,
        ) -> LocalDbRaftSnapshot {
            LocalDbRaftSnapshot {
                running: true,
                node_id: 1,
                current_term,
                current_leader,
                last_applied_term: Some(current_term),
                last_applied_index,
            }
        }

        fn watermark(term: u64, leader_id: u64, committed_index: u64) -> DbQuorumWatermark {
            watermark_with_protocol(
                term,
                leader_id,
                committed_index,
                hiqlite::DB_LOCAL_READ_PROTOCOL_VERSION,
            )
        }

        fn watermark_with_protocol(
            term: u64,
            leader_id: u64,
            committed_index: u64,
            local_read_protocol_version: u64,
        ) -> DbQuorumWatermark {
            DbQuorumWatermark {
                term,
                leader_id,
                committed_index,
                local_read_protocol_version,
            }
        }

        #[test]
        fn state_machine_size_sample_uses_the_fixed_local_components() {
            let data = tempfile::tempdir().expect("temporary Hiqlite root");
            let db_dir = data.path().join("state_machine/db");
            let snapshots = data.path().join("state_machine/snapshots/nested");
            let logs = data.path().join("logs");
            std::fs::create_dir_all(&db_dir).expect("database directory");
            std::fs::create_dir_all(&snapshots).expect("snapshot directory");
            std::fs::create_dir_all(&logs).expect("log directory");
            std::fs::write(db_dir.join("plurx.db"), [0_u8; 11]).expect("database fixture");
            std::fs::write(db_dir.join("plurx.db-wal"), [0_u8; 13]).expect("WAL fixture");
            std::fs::write(snapshots.join("snapshot"), [0_u8; 17]).expect("snapshot fixture");
            std::fs::write(logs.join("segment"), [0_u8; 19]).expect("log fixture");

            let metrics = PassiveRaftMetrics::new(true)
                .with_state_machine_path(data.path().to_owned(), "plurx.db");
            metrics
                .sample_state_machine_bytes()
                .expect("sample state-machine files");

            assert_eq!(
                metrics.snapshot().state_machine_bytes,
                Some(StateMachineBytes {
                    db: 11,
                    wal: 13,
                    snapshots: 17,
                    logs: 19,
                })
            );
        }

        #[test]
        fn quorum_watermark_deadline_is_anchored_before_the_request() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(40), Some(1)), 10));
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 42),
                10_000_000_000,
                10_999_999_999,
            ));
            let before_deadline = metrics.snapshot_at_times(10, 10_999_999_999);
            assert!(before_deadline.watermark_valid);
            assert_eq!(
                before_deadline
                    .watermark
                    .expect("watermark")
                    .apply_lag_entries,
                Some(2)
            );

            let at_deadline = metrics.snapshot_at_times(11, 11_000_000_000);
            assert!(!at_deadline.watermark_valid);
            assert_eq!(
                at_deadline
                    .watermark
                    .expect("retained watermark")
                    .apply_lag_entries,
                None
            );
            assert!(!metrics.publish_watermark_at(
                watermark(7, 1, 43),
                11_000_000_000,
                12_000_000_000,
            ));
            assert_eq!(
                metrics
                    .snapshot_at_times(12, 12_000_000_000)
                    .watermark_errors,
                1
            );
        }

        #[test]
        fn bounded_replica_permit_requires_both_fresh_proofs_and_the_entry_budget() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(42), Some(1)), 10));
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 45),
                10_000_000_000,
                10_100_000_000,
            ));

            assert!(
                metrics
                    .try_bounded_replica_at(10, 10_200_000_000, 2)
                    .is_none(),
                "three unapplied entries exceed a two-entry budget"
            );
            let permit = metrics
                .try_bounded_replica_at(10, 10_200_000_000, 3)
                .expect("fresh local and quorum proofs");
            assert_eq!(permit.committed_index, 45);
            assert_eq!(permit.applied_index, 42);
            assert_eq!(
                permit.committed_index.saturating_sub(permit.applied_index),
                3
            );
            assert!(permit.remains_valid_at(10, 10_999_999_999));
            assert!(!permit.remains_valid_at(11, 11_000_000_000));
        }

        #[test]
        fn bounded_replica_permit_requires_the_watermark_sources_read_protocol() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(42), Some(1)), 10));
            assert!(metrics.publish_watermark_at(
                watermark_with_protocol(7, 1, 42, 0),
                10_000_000_000,
                10_100_000_000,
            ));

            let view = metrics.snapshot_at_times(10, 10_200_000_000);
            assert!(view.watermark_valid, "authority proof remains usable");
            assert!(!view.watermark_local_reads_supported);
            assert!(
                metrics
                    .try_bounded_replica_at(10, 10_200_000_000, 0)
                    .is_none(),
                "rolling-upgrade mismatch must use Authority"
            );

            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 42),
                10_300_000_000,
                10_400_000_000,
            ));
            assert!(
                metrics
                    .try_bounded_replica_at(10, 10_500_000_000, 0)
                    .is_some(),
                "matching source and receiver protocols may use the local replica"
            );
        }

        #[tokio::test]
        async fn bounded_replica_wrapper_issues_before_and_revalidates_after_one_local_read() {
            let metrics = PassiveRaftMetrics::new(true);
            let calls = Arc::new(AtomicU64::new(0));
            let unavailable_calls = Arc::clone(&calls);
            assert_eq!(
                metrics
                    .run_bounded_replica(0, move || {
                        unavailable_calls.fetch_add(1, Ordering::Relaxed);
                        async { 41 }
                    })
                    .await,
                None
            );
            assert_eq!(calls.load(Ordering::Relaxed), 0);

            assert!(metrics.publish(&local_sample(7, Some(45), Some(1))));
            let started_nanos = metrics.elapsed_nanos();
            assert!(metrics.publish_watermark(watermark(7, 1, 45), started_nanos));
            let available_calls = Arc::clone(&calls);
            assert_eq!(
                metrics
                    .run_bounded_replica(0, move || {
                        available_calls.fetch_add(1, Ordering::Relaxed);
                        async { 42 }
                    })
                    .await,
                Some(42)
            );
            assert_eq!(calls.load(Ordering::Relaxed), 1);
        }

        /// K-04 M2: a read-your-write fence above the sampled applied index
        /// refuses the permit before the local read runs, even though the
        /// bounded lag proof alone would grant it; at the fence it runs.
        #[tokio::test]
        async fn bounded_replica_after_refuses_before_reading_until_the_fence_is_applied() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish(&local_sample(7, Some(45), Some(1))));
            let started_nanos = metrics.elapsed_nanos();
            assert!(metrics.publish_watermark(watermark(7, 1, 48), started_nanos));
            let calls = Arc::new(AtomicU64::new(0));

            let fenced_calls = Arc::clone(&calls);
            assert_eq!(
                metrics
                    .run_bounded_replica_after(64, 46, move || {
                        fenced_calls.fetch_add(1, Ordering::Relaxed);
                        async { 1 }
                    })
                    .await,
                None,
                "applied 45 is inside the lag budget but below the write fence 46"
            );
            assert_eq!(calls.load(Ordering::Relaxed), 0);

            let applied_calls = Arc::clone(&calls);
            assert_eq!(
                metrics
                    .run_bounded_replica_after(64, 45, move || {
                        applied_calls.fetch_add(1, Ordering::Relaxed);
                        async { 2 }
                    })
                    .await,
                Some(2)
            );
            assert_eq!(calls.load(Ordering::Relaxed), 1);
        }

        #[test]
        fn bounded_replica_permit_deadline_is_not_extended_by_a_newer_watermark() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(45), Some(1)), 10));
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 45),
                10_000_000_000,
                10_100_000_000,
            ));
            let permit = metrics
                .try_bounded_replica_at(10, 10_200_000_000, 0)
                .expect("initial permit");

            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 45),
                10_600_000_000,
                10_700_000_000,
            ));
            assert!(permit.remains_valid_at(10, 10_999_999_999));
            assert!(
                !permit.remains_valid_at(11, 11_000_000_000),
                "a refresh must not extend a capability issued from the older request"
            );
        }

        #[test]
        fn bounded_replica_permit_rejects_remote_authority_and_generation_changes() {
            let remote = PassiveRaftMetrics::remote_authority();
            assert!(remote.publish_watermark_at(
                watermark(7, 1, 45),
                10_000_000_000,
                10_100_000_000,
            ));
            assert!(
                remote
                    .try_bounded_replica_at(10, 10_200_000_000, u64::MAX)
                    .is_none(),
                "a remote serving process has no local replica proof"
            );

            let local = PassiveRaftMetrics::new(true);
            assert!(local.publish_at(&local_sample(7, Some(45), Some(1)), 10));
            assert!(local.publish_watermark_at(
                watermark(7, 1, 45),
                10_000_000_000,
                10_100_000_000,
            ));
            let permit = local
                .try_bounded_replica_at(10, 10_200_000_000, 0)
                .expect("initial permit");

            assert!(local.publish_at(&local_sample(8, Some(46), Some(2)), 10));
            assert!(local.publish_watermark_at(
                watermark(8, 2, 46),
                10_300_000_000,
                10_400_000_000,
            ));
            assert!(
                !permit.remains_valid_at(10, 10_500_000_000),
                "a fresh proof in a new term cannot revive an old permit"
            );
        }

        #[test]
        fn successor_watermark_revokes_old_permit_before_the_local_watch_catches_up() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(45), Some(1)), 10));
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 45),
                10_000_000_000,
                10_100_000_000,
            ));
            let permit = metrics
                .try_bounded_replica_at(10, 10_200_000_000, 0)
                .expect("old-generation permit");

            assert!(!metrics.publish_watermark_at(
                watermark(6, 9, 44),
                10_250_000_000,
                10_300_000_000,
            ));
            assert!(
                permit.remains_valid_at(10, 10_350_000_000),
                "a genuinely delayed older generation must not revoke the retained proof"
            );

            assert!(!metrics.publish_watermark_at(
                watermark(8, 2, 46),
                10_400_000_000,
                10_500_000_000,
            ));
            assert!(
                !permit.remains_valid_at(10, 10_600_000_000),
                "a successful successor proof must immediately revoke the old capability"
            );
            assert!(
                metrics
                    .try_bounded_replica_at(10, 10_600_000_000, u64::MAX)
                    .is_none(),
                "the stale local observation cannot negotiate a new permit"
            );

            assert!(metrics.publish_at(&local_sample(8, Some(46), Some(2)), 10));
            assert!(metrics.publish_watermark_at(
                watermark(8, 2, 46),
                10_650_000_000,
                10_700_000_000,
            ));
            assert!(
                metrics
                    .try_bounded_replica_at(10, 10_800_000_000, 0)
                    .is_some(),
                "matching local and quorum successor proofs recover eligibility"
            );
        }

        #[test]
        fn bounded_replica_permit_is_revoked_when_the_latest_entry_gap_grows() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(45), Some(1)), 10));
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 45),
                10_000_000_000,
                10_100_000_000,
            ));
            let permit = metrics
                .try_bounded_replica_at(10, 10_200_000_000, 0)
                .expect("zero-lag permit");

            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 46),
                10_300_000_000,
                10_400_000_000,
            ));
            assert!(
                !permit.remains_valid_at(10, 10_500_000_000),
                "the second phase must enforce the configured lag budget too"
            );
        }

        /// A proof this node was already serving under survives a newer
        /// watermark it has not applied, and only until its own deadline.
        ///
        /// This is the self-inflicted outage the continuity change exists to
        /// stop. Publishing a newer committed index overwrites the anchor in
        /// the atomics, so the older proof's original deadline is simply gone
        /// and eligibility drops the instant apply falls one entry behind —
        /// on a node that is in the quorum, holding a live proof, with nothing
        /// actually wrong with it. Every session on it is then torn down.
        ///
        /// The retained proof keeps the *original* anchor and nothing else.
        /// The assertions walk right up to that deadline and one nanosecond
        /// past it, from a captured proof whose replacement is comfortably
        /// fresh — so a lease measured from the newer watermark, or restamped
        /// on catch-up, fails here rather than in a partition.
        #[test]
        fn a_serving_proof_outlives_a_newer_unapplied_watermark_until_its_own_deadline() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(45), Some(1)), 10));
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 45),
                10_000_000_000,
                10_100_000_000,
            ));
            let proof = metrics
                .eligible_serving_proof_at(10, 10_200_000_000)
                .expect("a node serving at zero lag holds a proof");

            // The newer watermark lands, anchored 300 ms later, and local
            // apply has not moved. Today this is the moment serving is lost.
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 46),
                10_300_000_000,
                10_400_000_000,
            ));
            assert_eq!(
                metrics
                    .snapshot_at_times(10, 10_500_000_000)
                    .watermark
                    .expect("a watermark")
                    .apply_lag_entries,
                Some(1),
                "the fixture must actually put local apply behind"
            );
            assert!(
                metrics.serving_proof_remains_valid_at(&proof, 10, 10_500_000_000),
                "the proof this node was already serving under has not expired"
            );

            // Catching up does not restamp it, and neither does the newer
            // watermark: the deadline is the original anchor plus the lease,
            // to the nanosecond.
            assert!(metrics.publish_at(&local_sample(7, Some(46), Some(1)), 11));
            assert!(
                metrics.serving_proof_remains_valid_at(&proof, 11, 10_999_999_999),
                "valid to the last nanosecond of its own lease"
            );
            assert!(
                !metrics.serving_proof_remains_valid_at(&proof, 11, 11_000_000_000),
                "and never one nanosecond past it, however fresh the replacement is"
            );

            // The replacement proof is still perfectly good at that instant,
            // which is what makes the expiry above the original one rather
            // than an artefact of everything having gone stale together.
            assert!(
                metrics
                    .eligible_serving_proof_at(11, 11_000_000_000)
                    .is_some(),
                "the caught-up node earns a fresh proof of its own"
            );
        }

        /// Every way a retained proof must die, from one fixture each.
        ///
        /// Continuity widens exactly one thing — apply lag — and nothing else.
        /// A term change, a leader change, an epoch change, an explicit
        /// invalidation and a stale local sample are all still hard drops, and
        /// they are checked against live state on every poll rather than
        /// trusted from the moment of capture.
        #[test]
        fn a_retained_serving_proof_dies_on_every_generation_change() {
            let captured = || {
                let metrics = PassiveRaftMetrics::new(true);
                assert!(metrics.publish_at(&local_sample(7, Some(45), Some(1)), 10));
                assert!(metrics.publish_watermark_at(
                    watermark(7, 1, 45),
                    10_000_000_000,
                    10_100_000_000,
                ));
                let proof = metrics
                    .eligible_serving_proof_at(10, 10_200_000_000)
                    .expect("a proof");
                assert!(
                    metrics.serving_proof_remains_valid_at(&proof, 10, 10_200_000_000),
                    "the fixture starts from a proof that is actually valid"
                );
                (metrics, proof)
            };

            let (metrics, proof) = captured();
            assert!(metrics.publish_at(&local_sample(8, Some(45), Some(1)), 10));
            assert!(
                !metrics.serving_proof_remains_valid_at(&proof, 10, 10_300_000_000),
                "a new term is a new generation"
            );

            let (metrics, proof) = captured();
            assert!(metrics.publish_at(&local_sample(7, Some(45), Some(2)), 10));
            assert!(
                !metrics.serving_proof_remains_valid_at(&proof, 10, 10_300_000_000),
                "a new leader is a new generation"
            );

            let (metrics, proof) = captured();
            assert!(metrics.publish_at(&local_sample(7, Some(45), None), 10));
            assert!(
                !metrics.serving_proof_remains_valid_at(&proof, 10, 10_300_000_000),
                "a node that has lost sight of its leader is not serving on this"
            );

            // Losing the leader and seeing the same one again does not
            // resurrect the proof, and this is the case the observation epoch
            // exists for rather than the invalidation flag. The flap sets
            // `watermark_invalidated`, but the *next successful watermark
            // publish clears it* — so after a flap and a fresh sample the only
            // thing still distinguishing the old proof from a current one is
            // the epoch it was captured under. Without that comparison a proof
            // from before the flap is honoured after it.
            assert!(metrics.publish_at(&local_sample(7, Some(45), Some(1)), 10));
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 45),
                10_400_000_000,
                10_450_000_000,
            ));
            assert!(
                metrics
                    .eligible_serving_proof_at(10, 10_500_000_000)
                    .is_some(),
                "the fixture must reach a state where a fresh proof is earnable, \
                 or it is testing the invalidation flag rather than the epoch"
            );
            assert!(
                !metrics.serving_proof_remains_valid_at(&proof, 10, 10_500_000_000),
                "a proof captured before a leader flap is not valid after it"
            );

            let (metrics, proof) = captured();
            // A successor generation invalidates the retained proof even
            // though its own publish is rejected.
            assert!(!metrics.publish_watermark_at(
                watermark(8, 2, 46),
                10_250_000_000,
                10_260_000_000,
            ));
            assert!(
                !metrics.serving_proof_remains_valid_at(&proof, 10, 10_300_000_000),
                "an explicit invalidation is a hard drop"
            );

            let (metrics, proof) = captured();
            assert!(
                !metrics.serving_proof_remains_valid_at(
                    &proof,
                    10 + PASSIVE_METRICS_FRESHNESS_SECS + 1,
                    10_300_000_000
                ),
                "a local sample this stale cannot bind anything"
            );
        }

        /// C1 (a): W(n) is published while this node lags it, W(n+1) lands
        /// and overwrites it, and only then does apply reach W(n). Today the
        /// node never sees zero lag for W(n) and fences itself; with the ring
        /// it is eligible on W(n), with W(n)'s original deadline and no later.
        #[test]
        fn a_confirmation_applied_after_a_newer_one_landed_proves_authority_on_its_own_deadline() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(45), Some(1)), 10));
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 46),
                10_000_000_000,
                10_100_000_000,
            ));
            assert!(
                metrics
                    .eligible_serving_proof_at(10, 10_200_000_000)
                    .is_none(),
                "the fixture must start with this node behind W(n)"
            );
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 47),
                10_500_000_000,
                10_600_000_000,
            ));
            // Apply reaches W(n) but not W(n+1).
            assert!(metrics.publish_at(&local_sample(7, Some(46), Some(1)), 10));
            assert_eq!(
                metrics
                    .snapshot_at_times(10, 10_700_000_000)
                    .watermark
                    .and_then(|watermark| watermark.apply_lag_entries),
                Some(1),
                "the newest confirmation is still ahead of local apply"
            );
            let proof = metrics
                .eligible_serving_proof_at(10, 10_700_000_000)
                .expect("an applied, live confirmation proves authority");
            assert_eq!(proof.committed_index, 46);
            assert_eq!(
                proof.started_nanos, 10_000_000_000,
                "the proof keeps W(n)'s own anchor, not W(n+1)'s"
            );
            assert!(metrics.serving_proof_remains_valid_at(&proof, 10, 10_999_999_999));
            assert!(
                !metrics.serving_proof_remains_valid_at(&proof, 11, 11_000_000_000),
                "and expires exactly one lease after W(n) started"
            );
            assert!(
                metrics
                    .eligible_serving_proof_at(11, 11_000_000_000)
                    .is_none(),
                "nothing else this node has applied is live at that instant"
            );
        }

        /// C1 (b), Astra's 0/250/500 ms case: confirmations start at 0, 250
        /// and 500 ms, and this node has applied only the first. The first
        /// stays eligible until its own lease expires, however many newer
        /// ones land, and the proof is always anchored on the newest one the
        /// node has applied.
        #[test]
        fn the_first_of_three_quick_confirmations_stays_eligible_until_its_own_lease_ends() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(40), Some(1)), 10));
            for (index, started) in [
                (41, 10_000_000_000_u64),
                (42, 10_250_000_000),
                (43, 10_500_000_000),
            ] {
                assert!(metrics.publish_watermark_at(
                    watermark(7, 1, index),
                    started,
                    started + 50_000_000,
                ));
            }
            assert!(metrics.publish_at(&local_sample(7, Some(41), Some(1)), 10));
            let proof = metrics
                .eligible_serving_proof_at(10, 10_600_000_000)
                .expect("the first confirmation has been applied");
            assert_eq!(
                (proof.committed_index, proof.started_nanos),
                (41, 10_000_000_000)
            );
            assert!(metrics
                .eligible_serving_proof_at(10, 10_999_999_999)
                .is_some());
            assert!(
                metrics
                    .eligible_serving_proof_at(11, 11_000_000_000)
                    .is_none(),
                "the first confirmation's own lease is the limit"
            );

            // Catching up to the second moves the anchor to the second.
            assert!(metrics.publish_at(&local_sample(7, Some(42), Some(1)), 11));
            let proof = metrics
                .eligible_serving_proof_at(11, 11_000_000_000)
                .expect("the second confirmation is applied and live");
            assert_eq!(
                (proof.committed_index, proof.started_nanos),
                (42, 10_250_000_000)
            );
        }

        /// C1 (c): a generation change, an invalidation and a regressed
        /// watermark each clear the ring, and nothing kept before is honoured
        /// after it — even once the same generation is confirmed again.
        #[test]
        fn a_generation_change_invalidation_or_regression_clears_the_confirmations() {
            let lagging = || {
                let metrics = PassiveRaftMetrics::new(true);
                assert!(metrics.publish_at(&local_sample(7, Some(45), Some(1)), 10));
                assert!(metrics.publish_watermark_at(
                    watermark(7, 1, 46),
                    10_000_000_000,
                    10_050_000_000,
                ));
                assert!(metrics.publish_watermark_at(
                    watermark(7, 1, 48),
                    10_500_000_000,
                    10_550_000_000,
                ));
                assert!(metrics.publish_at(&local_sample(7, Some(46), Some(1)), 10));
                assert!(
                    metrics
                        .eligible_serving_proof_at(10, 10_600_000_000)
                        .is_some(),
                    "the fixture starts eligible on a kept confirmation"
                );
                metrics
            };

            let metrics = lagging();
            assert!(metrics.publish_at(&local_sample(8, Some(46), Some(1)), 10));
            assert!(
                metrics
                    .eligible_serving_proof_at(10, 10_600_000_000)
                    .is_none(),
                "a new term clears the ring"
            );

            let metrics = lagging();
            assert!(metrics.publish_at(&local_sample(7, Some(46), Some(2)), 10));
            assert!(
                metrics
                    .eligible_serving_proof_at(10, 10_600_000_000)
                    .is_none(),
                "a new leader clears the ring"
            );

            let metrics = lagging();
            metrics.record_error();
            assert!(
                metrics
                    .eligible_serving_proof_at(10, 10_600_000_000)
                    .is_none(),
                "an invalidation clears the ring"
            );
            // The same generation confirmed again starts a new ring; the
            // confirmation of 46 from before the invalidation stays gone.
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 48),
                10_700_000_000,
                10_750_000_000,
            ));
            assert!(
                metrics
                    .eligible_serving_proof_at(10, 10_800_000_000)
                    .is_none(),
                "a confirmation from before an invalidation is never honoured after it"
            );

            let metrics = lagging();
            assert!(!metrics.publish_watermark_at(
                watermark(7, 1, 44),
                10_560_000_000,
                10_570_000_000,
            ));
            assert!(
                metrics
                    .eligible_serving_proof_at(10, 10_600_000_000)
                    .is_none(),
                "a regressed watermark clears the ring"
            );

            let metrics = lagging();
            assert!(!metrics.publish_watermark_at(
                watermark(8, 2, 49),
                10_560_000_000,
                10_570_000_000,
            ));
            assert!(
                metrics
                    .eligible_serving_proof_at(10, 10_600_000_000)
                    .is_none(),
                "a successor generation clears the ring even though its publish is rejected"
            );
        }

        /// E1 floor: only a confirmation whose attempt started after the fact
        /// counts, the lowest such index answers, and nothing answers before
        /// one exists, after the ring is cleared, or without a local binding.
        #[test]
        fn confirmed_since_answers_only_confirmations_started_after_the_fact() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(100), Some(1)), 10));
            assert_eq!(metrics.confirmed_since_nanos(0), None, "no watermark yet");
            for (step, committed) in [(0_u64, 101_u64), (1, 104), (2, 109)] {
                let started = 10_000_000_000 + step * 500_000_000;
                assert!(metrics.publish_watermark_at(
                    watermark(7, 1, committed),
                    started,
                    started + 40_000_000,
                ));
            }
            assert_eq!(metrics.confirmed_since_nanos(9_999_999_999), Some(101));
            assert_eq!(
                metrics.confirmed_since_nanos(10_000_000_000),
                Some(104),
                "an attempt that started at the fact's instant does not count"
            );
            assert_eq!(metrics.confirmed_since_nanos(10_700_000_000), Some(109));
            assert_eq!(metrics.confirmed_since_nanos(11_000_000_000), None);

            // A successor generation clears the ring: nothing from the old
            // generation answers, and the floor waits for the new one.
            let sequence = metrics.begin_write();
            metrics.clear_confirmations();
            metrics.end_write(sequence);
            assert_eq!(metrics.confirmed_since_nanos(0), None);

            let remote = PassiveRaftMetrics::remote_authority();
            assert!(remote.publish_watermark_at(watermark(7, 1, 101), 10, 20));
            assert_eq!(
                remote.confirmed_since_nanos(0),
                None,
                "no replica to apply it to"
            );
        }

        /// C1 (d): at both the 500 ms and the 250 ms cadence a full ring only
        /// ever drops a confirmation that has already expired, and the newest
        /// applied one stays usable throughout.
        #[test]
        fn a_full_confirmation_ring_only_drops_expired_entries_at_both_cadences() {
            for period in [500_000_000_u64, 250_000_000] {
                let metrics = PassiveRaftMetrics::new(true);
                assert!(metrics.publish_at(&local_sample(7, Some(100), Some(1)), 10));
                for step in 0..20_u64 {
                    let started = 10_000_000_000 + step * period;
                    // The debug assertion in `append_confirmation` is the
                    // check: a dropped live entry panics this test.
                    assert!(metrics.publish_watermark_at(
                        watermark(7, 1, 101 + step),
                        started,
                        started + 40_000_000,
                    ));
                    // Apply trails the newest confirmation by one.
                    assert!(metrics.publish_at(&local_sample(7, Some(100 + step), Some(1)), 10));
                    if step > 0 {
                        let proof = metrics
                            .eligible_serving_proof_at(10, started + 50_000_000)
                            .expect("the previous confirmation is applied and live");
                        assert_eq!(proof.committed_index, 100 + step);
                        assert_eq!(proof.started_nanos, started - period);
                    }
                }
                assert_eq!(
                    metrics.inner.confirmation_count.load(Ordering::Relaxed),
                    QUORUM_CONFIRMATIONS as u64
                );
            }
        }

        /// C1 (d), the other side: a ring that is asked to drop a live entry
        /// fails closed. It loses that entry's eligibility, grants nothing in
        /// its place and counts the drop, in debug and release builds alike,
        /// and it never panics inside the write section: every reader still
        /// answers afterwards.
        #[test]
        fn a_full_confirmation_ring_fails_closed_when_it_would_drop_a_live_entry() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(101), Some(1)), 10));
            // Seven confirmations inside one lease: denser than the sampler
            // can ever produce.
            for step in 0..=QUORUM_CONFIRMATIONS as u64 {
                let started = 10_000_000_000 + step * 10_000_000;
                assert!(metrics.publish_watermark_at(
                    watermark(7, 1, 101 + step),
                    started,
                    started + 1_000_000,
                ));
            }
            assert!(
                metrics
                    .eligible_serving_proof_at(10, 10_100_000_000)
                    .is_none(),
                "the only applied confirmation was dropped, so nothing is eligible"
            );
            assert_eq!(
                metrics
                    .inner
                    .confirmations_dropped_live
                    .load(Ordering::Relaxed),
                1,
                "the drop is counted once"
            );
            assert_eq!(
                metrics.inner.sequence.load(Ordering::Acquire) & 1,
                0,
                "no write section is left open"
            );
            assert!(
                metrics
                    .try_bounded_replica_at(10, 10_100_000_000, 64)
                    .is_some(),
                "a reader still answers"
            );
        }

        /// C1 (e): the bounded-replica read path is untouched. A node that is
        /// eligible to serve on a kept confirmation still has its lagging
        /// local reads refused.
        #[test]
        fn bounded_replica_reads_still_refuse_on_lag_while_a_kept_confirmation_serves() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(45), Some(1)), 10));
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 46),
                10_000_000_000,
                10_050_000_000,
            ));
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 47),
                10_500_000_000,
                10_550_000_000,
            ));
            assert!(metrics.publish_at(&local_sample(7, Some(46), Some(1)), 10));
            assert!(metrics
                .eligible_serving_proof_at(10, 10_600_000_000)
                .is_some());
            assert!(
                metrics
                    .try_bounded_replica_at(10, 10_600_000_000, 0)
                    .is_none(),
                "a zero-lag bounded read is still refused one entry behind"
            );
            assert!(metrics
                .try_bounded_replica_at(10, 10_600_000_000, 1)
                .is_some());
        }

        /// Continuity must never let a node serve past what an election could
        /// finish, and the arithmetic that guarantees it is not obvious.
        ///
        /// The retained anchor is by construction never later than the current
        /// watermark's, so a retained proof always expires first, and the
        /// window it opens is bounded by the same `QUORUM_WATERMARK_LEASE`
        /// that bounds every proof. Which means the existing invariant — a
        /// lease shorter than the vendor election floor — covers this change
        /// without being relaxed, and the previous release's 1,500 ms floor
        /// still holds for a mixed-version cluster.
        #[test]
        fn retained_serving_proofs_cannot_outlive_the_election_floors() {
            const PREVIOUS_RELEASE_ELECTION_FLOOR_MS: u128 = 1_500;
            let config = hiqlite::NodeConfig::default_raft_config(1_000);
            assert!(
                QUORUM_WATERMARK_LEASE.as_millis() < u128::from(config.election_timeout_min),
                "retention is bounded by the same lease, so it cannot outlast an election"
            );
            assert!(
                QUORUM_WATERMARK_LEASE.as_millis() < PREVIOUS_RELEASE_ELECTION_FLOOR_MS,
                "and it must still hold against the previous release's floor"
            );

            // A retained anchor is never later than the current watermark's,
            // so retention never reaches further than trusting the current
            // proof would have.
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(45), Some(1)), 10));
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 45),
                10_000_000_000,
                10_100_000_000,
            ));
            let proof = metrics
                .eligible_serving_proof_at(10, 10_200_000_000)
                .expect("a proof");
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 46),
                10_600_000_000,
                10_700_000_000,
            ));
            assert!(
                !metrics.serving_proof_remains_valid_at(&proof, 10, 11_000_000_000),
                "the retained proof is gone while the newer one is still live"
            );
            assert!(
                metrics
                    .snapshot_at_times(10, 11_000_000_000)
                    .watermark_valid,
                "which is the point: retention expires first, never last"
            );
        }

        #[test]
        fn watermark_lease_path_has_no_wall_clock_dependency() {
            let source = include_str!("migration.rs");
            let snapshot_path = source
                .split_once("pub fn snapshot(&self) -> PassiveRaftMetricsView")
                .expect("snapshot path")
                .1
                .split_once("fn publish(&self")
                .expect("end snapshot path")
                .0;
            let publication_path = source
                .split_once("fn elapsed_nanos(&self)")
                .expect("watermark publication path")
                .1
                .split_once("fn record_watermark_error")
                .expect("end watermark publication path")
                .0;
            let request_start_path = source
                .split_once("fn begin_quorum_attempt(&self")
                .expect("request-start clock path")
                .1
                .split_once("fn finish_quorum_attempt")
                .expect("end request-start clock path")
                .0;
            let sampler_path = source
                .split_once("async fn run_quorum_watermark_loop")
                .expect("watermark sampler path")
                .1
                .split_once("async fn run_passive_metrics_loop")
                .expect("end watermark sampler path")
                .0;

            for (name, path) in [
                ("snapshot", snapshot_path),
                ("publication", publication_path),
                ("request start", request_start_path),
                ("sampler", sampler_path),
            ] {
                for forbidden in ["SystemTime", "UNIX_EPOCH", "Utc::", "unix_"] {
                    assert!(
                        !path.contains(forbidden),
                        "{name} path introduced wall-clock dependency {forbidden}"
                    );
                }
            }
            assert!(snapshot_path.contains("started_at.elapsed()"));
            assert!(publication_path.contains("started_at.elapsed()"));
            assert!(request_start_path.contains("started_nanos: self.elapsed_nanos()"));
            assert!(sampler_path.contains("metrics.begin_quorum_attempt("));
            assert!(sampler_path.contains("metrics.quorum_attempt().started_nanos"));
        }

        #[test]
        fn every_term_or_leader_transition_invalidates_the_old_generation() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(42), Some(1)), 10));
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 42),
                10_000_000_000,
                10_100_000_000,
            ));
            assert!(
                metrics
                    .snapshot_at_times(10, 10_200_000_000)
                    .watermark_valid
            );

            assert!(metrics.publish_at(&local_sample(7, Some(42), None), 10));
            assert!(
                !metrics
                    .snapshot_at_times(10, 10_300_000_000)
                    .watermark_valid
            );
            assert!(metrics.publish_at(&local_sample(7, Some(42), Some(1)), 10));
            assert!(
                !metrics
                    .snapshot_at_times(10, 10_400_000_000)
                    .watermark_valid,
                "Some -> None -> same leader must not resurrect the old proof"
            );

            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 42),
                10_400_000_000,
                10_500_000_000,
            ));
            assert!(
                metrics
                    .snapshot_at_times(10, 10_600_000_000)
                    .watermark_valid
            );

            assert!(metrics.publish_at(&local_sample(8, Some(43), Some(2)), 10));
            assert!(
                !metrics
                    .snapshot_at_times(10, 10_700_000_000)
                    .watermark_valid
            );
            assert!(
                !metrics.publish_watermark_at(watermark(7, 1, 44), 10_700_000_000, 10_800_000_000,),
                "a delayed old-term response must not revalidate"
            );
            assert!(metrics.publish_watermark_at(
                watermark(8, 2, 44),
                10_800_000_000,
                10_900_000_000,
            ));
            assert!(
                metrics
                    .snapshot_at_times(10, 11_000_000_000)
                    .watermark_valid
            );
        }

        #[test]
        fn watermark_failures_do_not_extend_or_regress_the_last_proof() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(42), Some(1)), 10));
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 45),
                10_000_000_000,
                10_100_000_000,
            ));
            metrics.record_watermark_error();
            let retained = metrics.snapshot_at_times(10, 10_900_000_000);
            assert!(retained.watermark_valid);
            assert_eq!(retained.watermark_errors, 1);
            assert_eq!(retained.watermark_age_millis, Some(900));

            assert!(!metrics.publish_watermark_at(
                watermark(7, 1, 44),
                10_900_000_000,
                10_950_000_000,
            ));
            let expired = metrics.snapshot_at_times(11, 11_000_000_000);
            assert!(!expired.watermark_valid);
            assert_eq!(expired.watermark.expect("retained").committed_index, 45);
            assert_eq!(expired.watermark_errors, 2);
        }

        #[test]
        fn remote_authority_never_invents_a_local_replica_or_apply_lag() {
            let metrics = PassiveRaftMetrics::remote_authority();
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 45),
                10_000_000_000,
                10_100_000_000,
            ));

            let current = metrics.snapshot_at_times(10, 10_200_000_000);
            assert!(!current.local_source);
            assert!(current.sample.is_none());
            assert!(current.watermark_source);
            assert!(!current.watermark_requires_local_binding);
            assert!(current.watermark_valid);
            assert_eq!(
                current
                    .watermark
                    .expect("remote authority")
                    .apply_lag_entries,
                None
            );

            metrics.record_watermark_error();
            let retained = metrics.snapshot_at_times(10, 10_999_999_999);
            assert!(retained.watermark_valid);
            assert_eq!(retained.watermark_errors, 1);

            let expired = metrics.snapshot_at_times(11, 11_000_000_000);
            assert!(!expired.watermark_valid);
            assert_eq!(
                expired
                    .watermark
                    .expect("retained remote authority")
                    .apply_lag_entries,
                None
            );
        }

        #[test]
        fn remote_authority_rejects_delayed_and_invalidates_conflicting_generations() {
            let metrics = PassiveRaftMetrics::remote_authority();
            assert!(metrics.publish_watermark_at(
                watermark(7, 1, 45),
                10_000_000_000,
                10_100_000_000,
            ));
            assert!(metrics.publish_watermark_at(
                watermark(8, 2, 46),
                10_200_000_000,
                10_300_000_000,
            ));
            assert!(!metrics.publish_watermark_at(
                watermark(7, 1, 47),
                10_300_000_000,
                10_400_000_000,
            ));
            assert!(!metrics.publish_watermark_at(
                watermark(8, 3, 47),
                10_400_000_000,
                10_500_000_000,
            ));

            let current = metrics.snapshot_at_times(10, 10_600_000_000);
            assert!(
                !current.watermark_valid,
                "a conflicting same-term leader must revoke the retained proof immediately"
            );
            let watermark = current.watermark.expect("latest remote authority");
            assert_eq!(watermark.committed_index, 46);
            assert_eq!(watermark.apply_lag_entries, None);
            assert_eq!(current.watermark_errors, 2);
        }

        #[test]
        fn remote_authority_sampler_never_polls_replica_management_metrics() {
            let source = include_str!("migration.rs");
            let constructor = source
                .split_once("pub fn replicated_remote")
                .expect("remote monitor constructor")
                .1
                .split_once("pub fn metrics_handle")
                .expect("end remote monitor constructor")
                .0;
            let sampler = source
                .split_once("pub async fn passive_metrics_loop")
                .expect("passive sampler")
                .1
                .split_once("pub async fn status")
                .expect("end passive sampler")
                .0;

            assert!(constructor.contains("PassiveRaftMetrics::remote_authority()"));
            assert!(!constructor.contains("local_db_raft_metrics"));
            assert!(!sampler.contains("metrics_db"));
        }

        #[test]
        fn watermark_counter_saturates() {
            let metrics = PassiveRaftMetrics::new(true);
            metrics
                .inner
                .watermark_errors
                .store(u64::MAX, Ordering::Relaxed);
            metrics.record_watermark_error();
            assert_eq!(metrics.snapshot().watermark_errors, u64::MAX);
        }

        #[test]
        fn watermark_lease_is_shorter_than_the_vendor_election_floor() {
            let config = hiqlite::NodeConfig::default_raft_config(1_000);
            assert!(
                QUORUM_WATERMARK_LEASE.as_millis() < u128::from(config.election_timeout_min),
                "an isolated former leader must lose its proof before a new election can finish"
            );
        }

        #[test]
        fn watermark_vendor_boundary_is_bounded_and_rolling_safe() {
            let management = include_str!("../../../../vendor/hiqlite/src/client/mgmt.rs");
            let api = include_str!("../../../../vendor/hiqlite/src/network/api.rs");
            let stream = include_str!("../../../../vendor/hiqlite/src/client/stream.rs");
            assert!(management.contains("DB_QUORUM_WATERMARK_MARKER"));
            assert!(management.contains("query_remote_req"));
            assert!(management.contains("ensure_linearizable"));
            assert!(management.contains("Duration::from_secs(1)"));
            assert!(api.contains("ApiStreamRequestPayload::QueryConsistent"));
            assert!(api.contains("db_quorum_watermark_local"));
            assert!(!api.contains("ApiStreamRequestPayload::QuorumWatermark"));
            assert!(!stream.contains("ClientStreamReq::QuorumWatermark"));

            let connection = rusqlite::Connection::open_in_memory().expect("SQLite");
            let old_server_result =
                connection.prepare("/* hiqlite-internal:db-quorum-watermark:v1 */ THIS IS NOT SQL");
            assert!(
                old_server_result.is_err(),
                "an old leader must reject the reserved marker as harmless invalid SQL"
            );
        }

        #[test]
        fn snapshot_metrics_use_explicit_build_and_install_hooks() {
            let builder = include_str!(
                "../../../../vendor/hiqlite/src/store/state_machine/sqlite/snapshot_builder.rs"
            );
            let state_machine = include_str!(
                "../../../../vendor/hiqlite/src/store/state_machine/sqlite/state_machine.rs"
            );
            let metrics = include_str!("../../../../vendor/hiqlite/src/snapshot_metrics.rs");
            assert!(builder.contains("SnapshotTimer::start(SnapshotOperation::Build)"));
            assert!(builder.contains("timer.success()"));
            assert!(state_machine.contains("SnapshotTimer::start(SnapshotOperation::Install)"));
            assert!(state_machine.contains("timer.success()"));
            assert!(metrics.contains("impl Drop for SnapshotTimer"));
            assert!(metrics.contains("cancellation, panic, and an early `?` are errors"));
            let private_handle =
                ["pub struct LocalDbSnapshot", "Metrics {\n    _private: (),"].concat();
            let public_default = ["impl Default for LocalDb", "SnapshotMetrics"].concat();
            let lazy_global = ["Once", "Lock"].concat();
            assert!(metrics.contains(&private_handle));
            assert!(metrics.contains("ArcSwapOption::const_empty()"));
            assert!(metrics.contains("load_full()"));
            assert!(!metrics.contains(&public_default));
            assert!(!metrics.contains(&lazy_global));
            assert!(!metrics.contains("node_id"));
            assert!(!metrics.contains("snapshot_id"));
            assert!(!metrics.contains("path_snapshots"));
        }

        #[test]
        fn passive_metrics_refresh_idle_samples_and_expire_without_refresh() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(42), Some(1)), 10));
            let stale = metrics.snapshot_at(41);
            assert_eq!(stale.age_seconds, Some(31));
            assert!(!stale.valid);

            assert!(metrics.publish_at(&local_sample(7, Some(42), Some(1)), 50));
            let fresh = metrics.snapshot_at(51);
            assert_eq!(fresh.age_seconds, Some(1));
            assert!(fresh.valid);
            assert_eq!(fresh.leader_changes, 0);
        }

        #[test]
        fn passive_metrics_reject_regressions_and_preserve_the_last_sample() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(42), Some(1)), 10));
            assert!(!metrics.publish_at(&local_sample(6, Some(41), Some(2)), 20));

            let view = metrics.snapshot_at(21);
            assert_eq!(view.errors, 1);
            assert_eq!(view.age_seconds, Some(11));
            assert_eq!(view.sample.expect("last good sample").current_term, 7);
            assert_eq!(
                view.sample.expect("last good sample").last_applied_index,
                Some(42)
            );
            assert_eq!(view.leader_changes, 0, "a rejected sample is not observed");
        }

        #[test]
        fn unhealthy_observation_stops_refreshing_the_last_good_sample() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(42), Some(1)), 10));
            let mut unhealthy = local_sample(7, Some(42), Some(1));
            unhealthy.running = false;
            assert!(!metrics.publish_at(&unhealthy, 20));

            let view = metrics.snapshot_at(26);
            assert_eq!(view.errors, 1);
            assert_eq!(view.age_seconds, Some(16));
            assert!(!view.valid);
            assert_eq!(view.sample.expect("retained sample").current_term, 7);
        }

        #[test]
        fn transient_unknown_leader_does_not_double_count_the_same_identity() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(42), Some(1)), 10));
            assert!(metrics.publish_at(&local_sample(7, Some(42), None), 11));
            assert!(metrics.publish_at(&local_sample(7, Some(42), Some(1)), 12));
            assert_eq!(metrics.snapshot_at(12).leader_changes, 0);

            assert!(metrics.publish_at(&local_sample(8, Some(43), Some(2)), 13));
            let changed = metrics.snapshot_at(13);
            assert_eq!(changed.leader_changes, 1);
            assert!(!changed.sample.expect("sample").is_leader);
        }

        #[test]
        fn passive_metric_counters_saturate() {
            let metrics = PassiveRaftMetrics::new(true);
            metrics.inner.errors.store(u64::MAX, Ordering::Relaxed);
            metrics
                .inner
                .leader_changes
                .store(u64::MAX, Ordering::Relaxed);
            metrics.record_error();
            assert!(metrics.publish_at(&local_sample(7, Some(42), Some(1)), 10));
            assert!(metrics.publish_at(&local_sample(8, Some(43), Some(2)), 11));
            let view = metrics.snapshot_at(11);
            assert_eq!(view.errors, u64::MAX);
            assert_eq!(view.leader_changes, u64::MAX);
        }

        #[test]
        fn passive_metrics_never_expose_a_torn_tuple() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(1, Some(10), Some(1)), 1));
            let writer = metrics.clone();
            let finished = Arc::new(AtomicBool::new(false));
            let writer_finished = Arc::clone(&finished);
            let handle = std::thread::spawn(move || {
                for term in 2..=5_000 {
                    let leader = if term % 2 == 0 { 2 } else { 1 };
                    assert!(writer
                        .publish_at(&local_sample(term, Some(term * 10), Some(leader)), term,));
                }
                writer_finished.store(true, Ordering::Release);
            });

            while !finished.load(Ordering::Acquire) {
                let view = metrics.snapshot_at(5_000);
                let sample = view.sample.expect("published sample");
                assert_eq!(sample.last_applied_index, Some(sample.current_term * 10));
                assert_eq!(sample.is_leader, !sample.current_term.is_multiple_of(2));
                assert_eq!(view.leader_changes, sample.current_term.saturating_sub(1));
            }
            handle.join().expect("metrics writer");
        }

        #[test]
        fn combined_local_and_watermark_view_never_exposes_a_torn_valid_lag() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish(&local_sample(1, Some(10), Some(1))));
            let started = metrics.elapsed_nanos();
            assert!(metrics.publish_watermark(watermark(1, 1, 15), started));
            let writer = metrics.clone();
            let finished = Arc::new(AtomicBool::new(false));
            let writer_finished = Arc::clone(&finished);
            let handle = std::thread::spawn(move || {
                for term in 2..=5_000 {
                    let leader = if term % 2 == 0 { 2 } else { 1 };
                    assert!(writer.publish(&local_sample(term, Some(term * 10), Some(leader))));
                    let started = writer.elapsed_nanos();
                    assert!(
                        writer.publish_watermark(watermark(term, leader, term * 10 + 5), started,)
                    );
                }
                writer_finished.store(true, Ordering::Release);
            });

            while !finished.load(Ordering::Acquire) {
                let view = metrics.snapshot();
                if view.watermark_valid {
                    assert_eq!(
                        view.watermark.expect("valid watermark").apply_lag_entries,
                        Some(5)
                    );
                } else if let Some(watermark) = view.watermark {
                    assert_eq!(watermark.apply_lag_entries, None);
                }
            }
            handle.join().expect("metrics writer");
        }

        struct FakePassiveSource {
            receiver: tokio::sync::watch::Receiver<LocalDbRaftSnapshot>,
            snapshots: Arc<AtomicU64>,
        }

        struct FakeWatermarkSource {
            sample: DbQuorumWatermark,
            delay: Duration,
            calls: Arc<AtomicU64>,
        }

        #[async_trait::async_trait]
        impl QuorumWatermarkSource for FakeWatermarkSource {
            async fn sample(&self) -> Result<DbQuorumWatermark, hiqlite::Error> {
                self.calls.fetch_add(1, Ordering::Relaxed);
                tokio::time::sleep(self.delay).await;
                Ok(self.sample)
            }
        }

        #[async_trait::async_trait]
        impl PassiveRaftSource for FakePassiveSource {
            fn snapshot(&self) -> LocalDbRaftSnapshot {
                self.snapshots.fetch_add(1, Ordering::Relaxed);
                self.receiver.borrow().clone()
            }

            async fn wait_for_change(&mut self) -> bool {
                self.receiver.changed().await.is_ok()
            }
        }

        /// The serving fence's sampler is counted: one `authority_read`,
        /// outside a request, under `quorum_watermark_sampler`, and not as a
        /// membership operation. The client points at no node, so the call
        /// ends in an error or is dropped by the bound; both are counted.
        #[tokio::test]
        async fn the_quorum_watermark_sampler_is_counted_under_its_label() {
            let counted = |table: Vec<(&'static str, [u64; 3])>| {
                table
                    .into_iter()
                    .find(|(method, _)| *method == "quorum_watermark_sampler")
                    .map_or(0, |(_, counts)| counts[1])
            };
            let before = counted(crate::store::background_store_operations_by_method());
            let source = crate::store::CountedClient::outside_membership(
                Client::remote(
                    vec!["127.0.0.1:1".to_owned()],
                    false,
                    false,
                    "unused".to_owned(),
                    true,
                    None,
                )
                .await
                .expect("construct a remote client"),
            );
            let _ = tokio::time::timeout(Duration::from_millis(200), source.sample()).await;
            assert!(
                counted(crate::store::background_store_operations_by_method()) > before,
                "the sampler's quorum read reaches the background family"
            );
            assert_eq!(
                counted(crate::store::cluster_membership_operations_by_method()),
                0,
                "the sampler is not the membership manager"
            );
        }

        #[tokio::test(start_paused = true)]
        async fn idle_observer_republishes_and_stops_on_cancellation() {
            let (_sender, receiver) =
                tokio::sync::watch::channel(local_sample(7, Some(42), Some(1)));
            let snapshots = Arc::new(AtomicU64::new(0));
            let metrics = PassiveRaftMetrics::new(true);
            let (cancel, cancelled) = tokio::sync::oneshot::channel();
            let task = tokio::spawn(run_passive_metrics_loop(
                FakePassiveSource {
                    receiver,
                    snapshots: Arc::clone(&snapshots),
                },
                metrics.clone(),
                async move {
                    let _ = cancelled.await;
                },
                Duration::from_millis(1),
            ));

            tokio::time::timeout(Duration::from_millis(100), async {
                while snapshots.load(Ordering::Relaxed) < 3 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("idle observer periodic refresh");
            assert!(metrics.snapshot().valid);
            cancel.send(()).expect("cancel observer");
            tokio::time::timeout(Duration::from_millis(100), task)
                .await
                .expect("observer cancellation timeout")
                .expect("observer task");
        }

        #[tokio::test(start_paused = true)]
        async fn watch_change_publishes_without_waiting_for_the_fallback_tick() {
            let (sender, receiver) =
                tokio::sync::watch::channel(local_sample(7, Some(42), Some(1)));
            let snapshots = Arc::new(AtomicU64::new(0));
            let metrics = PassiveRaftMetrics::new(true);
            let (cancel, cancelled) = tokio::sync::oneshot::channel();
            let task = tokio::spawn(run_passive_metrics_loop(
                FakePassiveSource {
                    receiver,
                    snapshots: Arc::clone(&snapshots),
                },
                metrics.clone(),
                async move {
                    let _ = cancelled.await;
                },
                Duration::from_secs(60),
            ));
            tokio::time::timeout(Duration::from_millis(100), async {
                while snapshots.load(Ordering::Relaxed) < 1 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("initial watch sample");

            sender
                .send(local_sample(8, Some(43), Some(2)))
                .expect("publish watch change");
            tokio::time::timeout(Duration::from_millis(100), async {
                while snapshots.load(Ordering::Relaxed) < 2 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("watch change must beat fallback tick");
            let view = metrics.snapshot();
            assert_eq!(view.sample.expect("changed sample").current_term, 8);
            assert_eq!(view.leader_changes, 1);
            cancel.send(()).expect("cancel observer");
            tokio::time::timeout(Duration::from_millis(100), task)
                .await
                .expect("observer cancellation timeout")
                .expect("observer task");
        }

        #[tokio::test(start_paused = true)]
        async fn closed_watch_records_one_error_and_exits_without_spinning() {
            let (sender, receiver) =
                tokio::sync::watch::channel(local_sample(7, Some(42), Some(1)));
            drop(sender);
            let metrics = PassiveRaftMetrics::new(true);
            let task = tokio::spawn(run_passive_metrics_loop(
                FakePassiveSource {
                    receiver,
                    snapshots: Arc::new(AtomicU64::new(0)),
                },
                metrics.clone(),
                std::future::pending(),
                Duration::from_millis(1),
            ));
            // Counted in scheduler turns: a loop that spins keeps the runtime
            // busy, so a paused clock would never reach a timeout.
            for _ in 0..100 {
                tokio::task::yield_now().await;
            }
            assert!(task.is_finished(), "closed watch must not spin");
            task.await.expect("observer task");
            assert_eq!(metrics.snapshot().errors, 1);
        }

        #[tokio::test(start_paused = true)]
        async fn watermark_sampler_cancellation_publishes_neither_value_nor_error() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish(&local_sample(7, Some(42), Some(1))));
            let calls = Arc::new(AtomicU64::new(0));
            let (cancel, cancelled) = tokio::sync::oneshot::channel();
            let task = tokio::spawn(run_quorum_watermark_loop(
                FakeWatermarkSource {
                    sample: watermark(7, 1, 42),
                    delay: Duration::from_secs(60),
                    calls: Arc::clone(&calls),
                },
                metrics.clone(),
                async move {
                    let _ = cancelled.await;
                },
                Duration::ZERO,
                Duration::from_millis(1),
                Duration::from_secs(120),
            ));
            tokio::time::timeout(Duration::from_millis(100), async {
                while calls.load(Ordering::Relaxed) == 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("sampler request started");
            cancel.send(()).expect("cancel sampler");
            tokio::time::timeout(Duration::from_millis(100), task)
                .await
                .expect("sampler cancellation timeout")
                .expect("sampler task");
            let view = metrics.snapshot();
            assert_eq!(view.watermark, None);
            assert_eq!(view.watermark_errors, 0);
            assert_eq!(calls.load(Ordering::Relaxed), 1);
            assert_eq!(metrics.quorum_attempt().latest_outcome, Some("cancelled"));
        }

        #[tokio::test(start_paused = true)]
        async fn watermark_expiry_evidence_precedes_timeout_and_joins_completion() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish_at(&local_sample(7, Some(42), Some(1)), 0));
            assert!(metrics.publish_watermark_at(watermark(7, 1, 42), 0, 0));
            let proof = metrics
                .eligible_serving_proof_at(0, 0)
                .expect("seeded proof");
            let calls = Arc::new(AtomicU64::new(0));
            let (cancel, cancelled) = tokio::sync::oneshot::channel();
            let task = tokio::spawn(run_quorum_watermark_loop(
                FakeWatermarkSource {
                    sample: watermark(7, 1, 42),
                    delay: Duration::from_secs(60),
                    calls: Arc::clone(&calls),
                },
                metrics.clone(),
                async move {
                    let _ = cancelled.await;
                },
                QUORUM_WATERMARK_REFRESH,
                QUORUM_WATERMARK_REFRESH,
                QUORUM_WATERMARK_TIMEOUT,
            ));
            tokio::task::yield_now().await;
            tokio::time::advance(QUORUM_WATERMARK_REFRESH).await;
            while calls.load(Ordering::Relaxed) == 0 {
                tokio::task::yield_now().await;
            }
            tokio::time::advance(QUORUM_WATERMARK_REFRESH).await;
            assert!(!metrics.serving_proof_remains_valid_at(
                &proof,
                1,
                duration_nanos(QUORUM_WATERMARK_LEASE)
            ));
            let expiry = metrics.quorum_attempt();
            assert!(expiry.in_flight);
            assert_eq!(expiry.sequence, 1);
            assert_eq!(expiry.target_leader, Some(1));
            assert_eq!(
                metrics.snapshot().watermark_errors,
                0,
                "at expiry the 500ms request has not timed out"
            );
            tokio::time::advance(QUORUM_WATERMARK_TIMEOUT - QUORUM_WATERMARK_REFRESH).await;
            while metrics.snapshot().watermark_errors == 0 {
                tokio::task::yield_now().await;
            }
            let completed = metrics.quorum_attempt();
            assert_eq!(completed.last_completed_sequence, expiry.sequence);
            assert_eq!(completed.latest_outcome, Some("timeout"));
            cancel.send(()).expect("cancel sampler");
            task.await.expect("sampler task");
        }

        #[test]
        fn quorum_error_categories_never_copy_sensitive_payloads() {
            assert_eq!(
                quorum_error_detail(&hiqlite::Error::Connect("token=secret endpoint".into())),
                ("connect", "leader connection failed")
            );
            assert_eq!(
                quorum_error_detail(&hiqlite::Error::Token("secret".into())),
                ("authorization", "leader request authorization failed")
            );
        }

        #[tokio::test(start_paused = true)]
        async fn watermark_sampler_timeout_keeps_the_source_absent() {
            let metrics = PassiveRaftMetrics::new(true);
            assert!(metrics.publish(&local_sample(7, Some(42), Some(1))));
            let (cancel, cancelled) = tokio::sync::oneshot::channel();
            let task = tokio::spawn(run_quorum_watermark_loop(
                FakeWatermarkSource {
                    sample: watermark(7, 1, 42),
                    delay: Duration::from_secs(60),
                    calls: Arc::new(AtomicU64::new(0)),
                },
                metrics.clone(),
                async move {
                    let _ = cancelled.await;
                },
                Duration::ZERO,
                Duration::from_millis(50),
                Duration::from_millis(1),
            ));
            tokio::time::timeout(Duration::from_millis(100), async {
                while metrics.snapshot().watermark_errors == 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("sampler timeout recorded");
            cancel.send(()).expect("cancel sampler");
            tokio::time::timeout(Duration::from_millis(100), task)
                .await
                .expect("sampler cancellation timeout")
                .expect("sampler task");
            let view = metrics.snapshot();
            assert_eq!(view.watermark, None);
            assert!(view.watermark_errors >= 1);
        }

        #[tokio::test]
        async fn sqlite_is_single_node_instead_of_misleadingly_synced() {
            let status = ReplicationMonitor::sqlite().status().await;
            assert_eq!(status.backend, ReplicationBackend::Sqlite);
            assert_eq!(status.health, ReplicationHealth::SingleNode);
            assert!(!status.clustered);
            assert_eq!(status.last_converged_at, None);
            assert!(status.explanation.contains("stored only on this server"));
        }

        #[test]
        fn a_voter_keeps_up_only_if_it_held_or_reached_what_the_last_read_covered() {
            let prior = PeerMemory {
                read: 4,
                term: 7,
                covered: Some(100),
                caught_up: [(2, true), (3, false)].into_iter().collect(),
            };
            let keeps_up =
                |term, node_id, matched| PeerMemory::keeps_up(Some(&prior), term, node_id, matched);
            assert!(
                keeps_up(7, 2, Some(90)),
                "caught up last read: in flight now"
            );
            assert!(
                keeps_up(7, 3, Some(100)),
                "has caught up to the last read since"
            );
            assert!(
                !keeps_up(7, 3, Some(99)),
                "behind what the last read covered"
            );
            assert!(!keeps_up(7, 3, None), "never matched in this term");
            assert!(keeps_up(8, 3, Some(1)), "a new term resets what is known");
            assert!(keeps_up(7, 4, Some(1)), "a voter the last read did not see");
            assert!(PeerMemory::keeps_up(None, 7, 3, None), "no read yet");
        }

        #[test]
        fn a_read_dropped_while_waiting_still_records_the_voters_it_waited_on() {
            let slot = PeerMemorySlot::default();
            let unsettled = PeerMemory {
                read: 2,
                term: 7,
                covered: Some(100),
                caught_up: [(2, true), (3, false)].into_iter().collect(),
            };
            drop(PendingPeers {
                slot: &slot,
                pending: Some(unsettled.clone()),
            });
            assert_eq!(slot.get(), Some(unsettled.clone()));
            slot.store(PeerMemory {
                read: 1,
                ..unsettled.clone()
            });
            assert_eq!(
                slot.get().map(|memory| memory.read),
                Some(2),
                "an older read never wins"
            );
            drop(PendingPeers {
                slot: &slot,
                pending: None,
            });
            assert_eq!(
                slot.get(),
                Some(unsettled),
                "a finished read leaves nothing pending"
            );
        }

        /// Three real in-process voters on loopback sockets this test holds.
        struct ThreeVoters {
            _root: tempfile::TempDir,
            clients: Vec<Client>,
        }

        impl ThreeVoters {
            async fn start() -> Self {
                let _ = rustls::crypto::ring::default_provider().install_default();
                let root = tempfile::tempdir().expect("three-voter root");
                let listeners = (0..3)
                    .map(|_| {
                        (
                            std::net::TcpListener::bind("127.0.0.1:0").expect("Raft port"),
                            std::net::TcpListener::bind("127.0.0.1:0").expect("API port"),
                        )
                    })
                    .collect::<Vec<_>>();
                let nodes = listeners
                    .iter()
                    .zip(1_u64..)
                    .map(|((raft, api), id)| hiqlite::Node {
                        id,
                        addr_raft: raft.local_addr().expect("Raft address").to_string(),
                        addr_api: api.local_addr().expect("API address").to_string(),
                    })
                    .collect::<Vec<_>>();
                let starts = listeners.into_iter().zip(1_u64..).map(|((raft, api), id)| {
                    let config = hiqlite::NodeConfig {
                        node_id: id,
                        nodes: nodes.clone(),
                        listeners: Some(hiqlite::NodeListeners { raft, api }),
                        listen_addr_api: std::borrow::Cow::Borrowed("127.0.0.1"),
                        listen_addr_raft: std::borrow::Cow::Borrowed("127.0.0.1"),
                        data_dir: std::borrow::Cow::Owned(
                            root.path()
                                .join(format!("node-{id}"))
                                .to_string_lossy()
                                .into_owned(),
                        ),
                        filename_db: std::borrow::Cow::Borrowed("peer-lag.db"),
                        secret_api: "peer-lag-api-secret".to_owned(),
                        secret_raft: "peer-lag-raft-secret".to_owned(),
                        tls_api: None,
                        tls_raft: None,
                        health_check_delay_secs: 0,
                        ..crate::cluster::migration::production_hiqlite_defaults_with_read_pool(1)
                    };
                    Box::pin(hiqlite::start_node(config))
                });
                let clients = futures_util::future::try_join_all(starts)
                    .await
                    .expect("three in-process voters");
                Self {
                    _root: root,
                    clients,
                }
            }

            /// The voter that leads once every peer has matched the log.
            async fn converged_leader(&self) -> Client {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
                let leads = self.clients.iter().map(|client| {
                    Box::pin(async move {
                        client
                            .wait_local_db_metrics(deadline, |metrics| {
                                metrics.current_leader == Some(metrics.id)
                                    && metrics.membership_config.voter_ids().count() == 3
                                    && metrics.replication.as_ref().is_some_and(|replication| {
                                        replication.len() == 3
                                            && replication.values().all(|matched| {
                                                matched.as_ref().map(|log| log.index)
                                                    == metrics.last_log_index
                                            })
                                    })
                            })
                            .await
                            .map(|_| client.clone())
                    })
                });
                futures_util::future::select_ok(leads)
                    .await
                    .expect("one voter leads a converged three-voter cluster")
                    .0
            }

            /// Stop one voter that is not `leader`, leaving the quorum of two.
            async fn stop_follower(&mut self, leader: &Client) {
                let leader_id = leader.metrics_db().await.expect("leader metrics").id;
                let mut index = 0;
                while index < self.clients.len() {
                    let id = self.clients[index]
                        .metrics_db()
                        .await
                        .expect("voter metrics")
                        .id;
                    if id != leader_id {
                        break;
                    }
                    index += 1;
                }
                self.clients
                    .remove(index)
                    .shutdown()
                    .await
                    .expect("follower shutdown");
            }

            async fn shutdown(self) {
                // A clustered member waits before it stops; stop them together.
                futures_util::future::try_join_all(self.clients.iter().map(Client::shutdown))
                    .await
                    .expect("voter shutdown");
            }
        }

        /// A leader's own write commits on a quorum of two while the third
        /// voter is still being sent the entry, and openraft publishes the
        /// match index after answering. Neither in-flight gap is lag.
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn three_voter_leader_stays_in_sync_through_its_own_replicated_writes() {
            let voters = Box::pin(ThreeVoters::start()).await;
            let leader = voters.converged_leader().await;
            let monitor = ReplicationMonitor::replicated(leader.clone(), "unused", "peer-lag.db");
            leader
                .execute(
                    "CREATE TABLE IF NOT EXISTS peer_lag (k INTEGER PRIMARY KEY, v INTEGER NOT NULL)",
                    hiqlite::params!(),
                )
                .await
                .expect("regression table");
            assert_eq!(
                monitor.status().await.health,
                ReplicationHealth::InSync,
                "a converged leader starts in sync"
            );
            let stop = tokio_util::sync::CancellationToken::new();
            let writes = async {
                let _stop = stop.clone().drop_guard();
                for write in 0_i64..200 {
                    leader
                        .execute(
                            "INSERT INTO peer_lag (k, v) VALUES ($1, $1)",
                            hiqlite::params!(write),
                        )
                        .await
                        .expect("replicated write");
                    let status = monitor.status().await;
                    assert_eq!(
                        status.health,
                        ReplicationHealth::InSync,
                        "after write {write}: {}",
                        status.explanation
                    );
                }
            };
            let reads = async {
                let mut sampled = 0_u32;
                while !stop.is_cancelled() {
                    let status = monitor.status().await;
                    assert_eq!(
                        status.health,
                        ReplicationHealth::InSync,
                        "read during writes: {}",
                        status.explanation
                    );
                    sampled += 1;
                    tokio::task::yield_now().await;
                }
                sampled
            };
            let ((), sampled) = tokio::join!(writes, reads);
            assert!(
                sampled > 0,
                "the concurrent reader must sample during the writes"
            );

            // A stopped voter is real lag. It is reported, and once a read has
            // seen it stall, later reads report it without waiting to settle.
            let mut voters = voters;
            voters.stop_follower(&leader).await;
            leader
                .execute(
                    "INSERT INTO peer_lag (k, v) VALUES (1000, 1000)",
                    hiqlite::params!(),
                )
                .await
                .expect("write on the remaining quorum");
            let first = monitor.status().await;
            assert_eq!(
                first.health,
                ReplicationHealth::Degraded,
                "{}",
                first.explanation
            );
            assert!(
                first.explanation.contains("one or more nodes"),
                "{}",
                first.explanation
            );
            for _ in 0..3 {
                let started = tokio::time::Instant::now();
                let status = monitor.status().await;
                assert_eq!(status.health, ReplicationHealth::Degraded);
                assert!(
                    started.elapsed() < REPLICATION_SETTLE / 2,
                    "a stalled voter must not cost every read the settle wait: {:?}",
                    started.elapsed()
                );
            }
            voters.shutdown().await;
        }

        #[tokio::test]
        async fn remote_client_cannot_construct_local_raft_observers() {
            let remote = Client::remote(
                vec!["127.0.0.1:1".to_owned()],
                false,
                false,
                "not-used".to_owned(),
                true,
                None,
            )
            .await
            .expect("construct remote client without discovery");
            match remote.local_db_raft_metrics() {
                Ok(_) => panic!("remote client must not expose a local watch"),
                Err(error) => assert!(error.to_string().contains("require a local node client")),
            }
            match remote.local_db_snapshot_metrics() {
                Ok(_) => panic!("remote client must not expose local snapshot metrics"),
                Err(error) => assert!(error.to_string().contains("require a local node client")),
            }
        }

        #[test]
        fn one_voter_replicated_store_is_in_sync_but_not_clustered() {
            let status = classify_replicated(&converged(1), None, 100);
            assert_eq!(status.health, ReplicationHealth::InSync);
            assert!(!status.clustered);
            assert_eq!(status.last_applied_term, Some(7));
            assert_eq!(status.last_applied_index, Some(42));
            assert_eq!(status.last_converged_at, Some(100));
            assert!(status.explanation.contains("one-node cluster"));
        }

        #[test]
        fn two_voters_are_degraded_reconfiguration_not_healthy_ha() {
            let status = classify_replicated(&converged(2), None, 100);
            assert_eq!(status.health, ReplicationHealth::Degraded);
            assert!(status.clustered);
            assert_eq!(status.behind_by, None);
            assert!(status.explanation.contains("not supported HA"));
        }

        #[test]
        fn local_apply_lag_is_degraded_and_keeps_the_last_convergence() {
            let prior = classify_replicated(&converged(3), None, 100);
            let status = classify_replicated(
                &ReplicationObservation {
                    last_log_index: Some(47),
                    last_applied_index: Some(42),
                    peer_matched_indexes: None,
                    ..converged(3)
                },
                Some(&prior),
                200,
            );
            assert_eq!(status.health, ReplicationHealth::Degraded);
            assert_eq!(status.behind_by, Some(5));
            assert_eq!(status.last_converged_at, Some(100));
            assert!(status.explanation.contains("on this node"));
        }

        #[test]
        fn a_lagging_peer_degrades_the_cluster_surface() {
            let status = classify_replicated(
                &ReplicationObservation {
                    peer_matched_indexes: Some(vec![Some(42), Some(37)]),
                    ..converged(3)
                },
                None,
                200,
            );
            assert_eq!(status.health, ReplicationHealth::Degraded);
            assert_eq!(status.behind_by, Some(5));
            assert!(status.clustered);
            assert!(status.explanation.contains("one or more nodes"));
        }

        #[test]
        fn an_unknown_peer_is_degraded_instead_of_silently_healthy() {
            let status = classify_replicated(
                &ReplicationObservation {
                    peer_matched_indexes: Some(vec![Some(42)]),
                    ..converged(3)
                },
                None,
                200,
            );
            assert_eq!(status.health, ReplicationHealth::Degraded);
            assert_eq!(status.behind_by, None);
        }

        #[test]
        fn a_missing_peer_after_a_committed_write_has_a_conservative_lag_bound() {
            let prior = classify_replicated(&converged(3), None, 100);
            let status = classify_replicated(
                &ReplicationObservation {
                    last_log_index: Some(45),
                    last_applied_index: Some(45),
                    peer_matched_indexes: Some(vec![Some(45)]),
                    ..converged(3)
                },
                Some(&prior),
                200,
            );
            assert_eq!(status.health, ReplicationHealth::Degraded);
            assert_eq!(status.behind_by, Some(3));
            assert_eq!(status.last_converged_at, Some(100));
        }

        #[test]
        fn a_caught_up_follower_claims_only_the_visibility_it_has() {
            let status = classify_replicated(
                &ReplicationObservation {
                    peer_matched_indexes: None,
                    ..converged(3)
                },
                None,
                100,
            );

            assert_eq!(status.health, ReplicationHealth::InSync);
            assert!(status.clustered);
            assert!(status
                .explanation
                .contains("every change sent by the leader"));
            assert!(status
                .explanation
                .contains("other nodes is visible on the leader"));
            assert!(!status.explanation.contains("every reporting peer"));
        }

        #[test]
        fn missing_peer_lag_survives_repeated_samples_and_tracks_new_writes() {
            let prior = classify_replicated(&converged(3), None, 100);
            let first_degraded = classify_replicated(
                &ReplicationObservation {
                    last_log_index: Some(45),
                    last_applied_index: Some(45),
                    peer_matched_indexes: Some(vec![Some(45)]),
                    ..converged(3)
                },
                Some(&prior),
                200,
            );
            let later_degraded = classify_replicated(
                &ReplicationObservation {
                    last_log_index: Some(50),
                    last_applied_index: Some(50),
                    peer_matched_indexes: Some(vec![Some(50)]),
                    ..converged(3)
                },
                Some(&first_degraded),
                300,
            );

            assert_eq!(first_degraded.behind_by, Some(3));
            assert_eq!(later_degraded.health, ReplicationHealth::Degraded);
            assert_eq!(later_degraded.behind_by, Some(8));
            assert_eq!(later_degraded.last_converged_at, Some(100));
        }

        #[test]
        fn replicated_json_has_only_the_privacy_safe_status_contract() {
            let prior = classify_replicated(&converged(3), None, 100);
            let status = classify_replicated(
                &ReplicationObservation {
                    last_log_index: Some(45),
                    last_applied_index: Some(45),
                    peer_matched_indexes: Some(vec![Some(45)]),
                    ..converged(3)
                },
                Some(&prior),
                200,
            );
            let serialized = serde_json::to_value(status).expect("serialize status");
            let keys = serialized
                .as_object()
                .expect("status object")
                .keys()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>();

            assert_eq!(
                keys,
                [
                    "backend",
                    "behind_by",
                    "checked_at",
                    "clustered",
                    "explanation",
                    "health",
                    "last_applied_index",
                    "last_applied_term",
                    "last_converged_at",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
                "replicated status must not expose users, media, paths, tokens, addresses, or membership"
            );
        }
    }
}
