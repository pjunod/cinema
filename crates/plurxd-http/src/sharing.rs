//! Process-local sharing transport. Saved enablement is never a readiness gate.
use crate::clock::clock_ms;
use crate::http::shared_receiver_refusal::{ReceiverSourceStartError, ReceiverStartReason};
use crate::serving_fence::{SpanOutcome, UnknownSpan};
use crate::state::AppState;
use plurx_core::{
    config::{SharingEgressConfig, SharingNetworkConfig},
    error::StoreError,
    secrets::CredentialKey,
    sharing_tls::{LiveNodeTls, NodeSocket, PinnedEgress, SharingTlsListener},
    store::{keys as setting_keys, stored_switch, Store},
};
use serde::Serialize;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

pub(crate) use plurxd_app::sharing::{
    asset_wire, control_wire, decision_wire, receiver_presentation, start_decode,
};
pub(crate) mod direct_wire;
pub(crate) mod series_titles;

impl plurxd_app::sharing_client::PeerEgress for SharingManager {
    fn peer_egress(&self) -> PinnedEgress {
        self.egress()
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct CertificateStatus {
    pub spki_sha256: String,
    pub expires_at_ms: i64,
}
#[derive(Clone, Serialize)]
pub(crate) struct ImportTransportStatus {
    pub import_id: uuid::Uuid,
    pub lifecycle_generation: i64,
    pub endpoint_generation: i64,
    pub checked_at_ms: i64,
    pub connection: &'static str,
}
#[derive(Clone, Serialize)]
pub(crate) struct SharingStatus {
    pub host_setup: crate::sharing_host::SetupStatus,
    pub source_activation_at_boot: Option<bool>,
    pub source_activation_current: Option<bool>,
    pub listener: &'static str,
    pub listener_address: String,
    pub certificate: Option<CertificateStatus>,
    pub certificate_renewal: &'static str,
    pub serve: &'static str,
    pub outbound: &'static str,
    pub tailscale_node_key_expiry: &'static str,
    pub topology_qualification: &'static str,
    pub imports: Vec<ImportTransportStatus>,
    pub receiver_recovery: ReceiverRecoveryStatus,
}
/// What this node's orphaned-receiver recovery owner is doing. Observations
/// of this process only; a stranded row keeps its durable lineage.
#[derive(Clone, Default, Serialize)]
pub(crate) struct ReceiverRecoveryStatus {
    pub last_scan_at_ms: Option<i64>,
    pub in_flight: Vec<uuid::Uuid>,
    pub retired_total: u64,
    pub stranded: Vec<StrandedReceiver>,
}
#[derive(Clone, Serialize)]
pub(crate) struct StrandedReceiver {
    pub incarnation_id: String,
    pub reason: &'static str,
    pub observed_at_ms: i64,
}
#[cfg(test)]
pub(crate) type MemberReply = (axum::http::StatusCode, serde_json::Value);
/// What a unit test answers in place of the Tailscale control API and the
/// applied membership.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct NetworkFixture {
    pub api: Option<String>,
    pub clustered: Option<bool>,
    /// When an issue stops asking for further shares.
    pub issue_timeout: Option<std::time::Duration>,
    /// What becomes of a member's answer to the operation named first; `None`
    /// loses it.
    pub member_reply: Option<fn(&str, MemberReply) -> Option<MemberReply>>,
    /// The other cluster members, answering in this process.
    pub members: Vec<crate::state::AppState>,
    /// Raft lists this node and no other.
    pub alone: bool,
}
pub(crate) struct SharingManager {
    pub(crate) accepted_drivers: crate::sharing_connection_custody::AcceptedDriverRegistry,
    #[allow(dead_code)] // Receiver HTTP registration follows relay qualification.
    pub(crate) receiver_starts: crate::http::shared_receiver_playback::ReceiverStartRegistry,
    pub key: Arc<CredentialKey>,
    pub network: SharingNetworkConfig,
    pub(crate) network_invite_error: Mutex<Option<crate::sharing_network::Problem>>,
    pub(crate) network_invite_lock: tokio::sync::Mutex<()>,
    /// What the Tailscale control API last said about this node's device
    /// shares; an observation for operators, never authority.
    pub(crate) network_observation: Mutex<crate::sharing_network::NetworkObservation>,
    /// What the last cleanup pass could not finish.
    pub(crate) network_swept: Mutex<crate::sharing_network::Swept>,
    /// The nodes with a recorded address that are missing from the roster, and
    /// since when this process has seen that.
    pub(crate) departed_since: Mutex<std::collections::BTreeMap<String, u64>>,
    /// The departed nodes' addresses whose devices Tailscale still had, and
    /// when it was asked.
    pub(crate) departed_addresses: Mutex<Option<(Vec<String>, i64)>>,
    /// The designated key holder this node misses from the roster, and since
    /// when.
    pub(crate) network_holder_absent: Mutex<Option<(String, i64)>>,
    /// The key holder's account status as this member last asked for it.
    pub(crate) network_holder_status:
        tokio::sync::Mutex<Option<crate::sharing_handoff::HolderStatus>>,
    #[cfg(test)]
    pub(crate) network_fixture: Mutex<NetworkFixture>,
    /// The host's Tailscale CLI is reachable from this process (not a
    /// container), so connection checks can consult this host's netmap.
    native_host: std::sync::atomic::AtomicBool,
    automatic_egress: RwLock<Option<std::net::IpAddr>>,
    /// Which Tailscale carries sharing: Cinema's own node or the host's.
    /// Changed only at startup and under [`Self::own_node_lock`].
    route: RwLock<(crate::sharing_route::Route, crate::sharing_route::Saved)>,
    /// The way out through the own node, published only while setup is ready.
    own_node_route: RwLock<Option<NodeSocket>>,
    /// Held by whoever changes the own node: the setup loop or its removal.
    pub(crate) own_node_lock: tokio::sync::Mutex<()>,
    key_directory: PathBuf,
    status: RwLock<SharingStatus>,
    lifetime: Mutex<Option<CancellationToken>>,
    catalogue_admission: Arc<CatalogueAdmission>,
    catalogue_cache: Mutex<CatalogueCache>,
    /// Plex transport state: the chosen connection per Plex import.
    pub(crate) plex: crate::plex_source::reader::PlexConnections,
    /// The Plex playback sessions this node owns.
    pub(crate) plex_sessions: crate::plex_source::playback::PlexSessions,
    /// The watched route's pending Plex marks (T4d).
    pub(crate) plex_marks: crate::plex_source::scrobble::PlexMarks,
    scope_control: Arc<tokio::sync::Semaphore>,
    wake: SharingWake,
    pub(crate) receiver_recovery: Mutex<ReceiverRecoveryStatus>,
}
/// How long the listener loop waits between looks while sharing is off,
/// unqualified or failed. A local enable cuts it short; the bound is for an
/// enable written on another node and for retrying a failed bind or TLS open.
const LISTENER_IDLE_POLL: Duration = Duration::from_secs(5);
/// The longest the claim loop sleeps when no import is due sooner. Matches the
/// takeover gate's idle tick. Replicated settings and import rows have no
/// change feed, so this is how an enable or an import written on another
/// node reaches this one; local writes wake the loop through [`SharingWake`].
const CLAIM_IDLE_POLL: Duration = plurx_core::store::watched_drain::IDLE_TICK_MAX;
/// How long a responding active import waits before its next refresh against
/// the Source. The same 60 s the failure backoff settles at, so a healthy
/// peer is asked no more often than one that has stopped answering, on every
/// node that runs the loop.
const ACTIVE_IMPORT_REFRESH: Duration = Duration::from_secs(60);
/// This node's sharing writes. Each loop has its own `Notify`, so
/// `notify_one` keeps a permit for a loop that is busy when the write lands
/// and the wake is never lost. A write made on another node is seen only on
/// the bounded polls above.
#[derive(Default)]
struct SharingWake {
    /// The listener loop, idle while sharing is off or unqualified.
    listener: tokio::sync::Notify,
    /// The claim loop, asleep until its next import is due.
    claims: tokio::sync::Notify,
}
/// Server-only received facts, retained for cleanup before any B publication
/// await. The authenticated credential is sealed into the upstream capsule;
/// it never crosses B's viewer response or a log boundary.
#[allow(dead_code)]
pub(crate) struct ReceiverSourceStartResult {
    pub summary: plurx_core::sharing::ImportSummary,
    pub credential: plurx_core::secrets::Secret,
    pub viewer_hash: String,
    pub endpoint: plurx_core::sharing::Endpoint,
    pub source: crate::http::sharing_direct_wire::DecodedSourceStart,
    pub receiver_presentation_affirmed: bool,
}
/// Transport inputs for one exact Source Start. The caller's clock stays
/// outside the canonical request bytes; connection custody survives every
/// re-post of that request.
pub(crate) struct ReceiverSourceStartRequest<'a> {
    pub request_json: &'a str,
    pub connection_lifetime: std::sync::Arc<dyn Send + Sync>,
    pub clock: Option<&'a crate::media_pool::CreateStartupBudget>,
    pub rejoin_window: Option<tokio::time::Instant>,
}
pub(crate) async fn enabled(store: &dyn Store) -> Result<bool, StoreError> {
    kind_enabled(store, plurx_core::sharing::ImportKind::Cinema).await
}
/// The receiving-side switch for one import's kind: Cinema imports follow
/// `sharing_enabled`, Plex imports `plex_source_enabled` (Plex plan §11).
pub(crate) async fn kind_enabled(
    store: &dyn Store,
    kind: plurx_core::sharing::ImportKind,
) -> Result<bool, StoreError> {
    let key = match kind {
        plurx_core::sharing::ImportKind::Cinema => setting_keys::SHARING_ENABLED,
        plurx_core::sharing::ImportKind::Plex => setting_keys::PLEX_SOURCE_ENABLED,
    };
    enabled_within(store.get_setting(key), Duration::from_secs(1)).await
}
/// Both receiving switches from one look, for a receiver path that lists or
/// names imports of either kind before it holds a Source scope proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReceiverSwitches {
    cinema: bool,
    plex: bool,
}
impl ReceiverSwitches {
    pub(crate) async fn read(store: &dyn Store) -> Result<Self, StoreError> {
        Ok(Self {
            cinema: enabled(store).await?,
            plex: kind_enabled(store, plurx_core::sharing::ImportKind::Plex).await?,
        })
    }
    /// The switch an import of `kind` follows.
    pub(crate) fn on(self, kind: plurx_core::sharing::ImportKind) -> bool {
        match kind {
            plurx_core::sharing::ImportKind::Cinema => self.cinema,
            plurx_core::sharing::ImportKind::Plex => self.plex,
        }
    }
    /// Whether any import could be received at all: a path that names no
    /// import refuses only when every switch is off.
    pub(crate) fn any(self) -> bool {
        self.cinema || self.plex
    }
}
/// The switch from one bounded read; a read past `deadline` is unknown.
async fn enabled_within(
    read: impl std::future::Future<Output = Result<Option<String>, StoreError>>,
    deadline: Duration,
) -> Result<bool, StoreError> {
    let result = tokio::time::timeout(deadline, read)
        .await
        .map_err(|_| StoreError::Identity("sharing authority unavailable".into()))??;
    Ok(stored_switch(result.as_deref(), false))
}
/// [`enabled`] as this node's applied settings view holds it, for the
/// listener and claim loops' look at the switch between passes (A4).
///
/// Either loop acts at most one poll late on a save made elsewhere today, and
/// a view answer is older by at most the proof lease plus apply lag; a save
/// made here raises the settings floor and wakes both loops, and the view
/// answers it from the authority until this replica holds it. Every step that
/// acts on an import re-reads [`enabled`] from the Store first. Same bound,
/// same parse and same error as [`enabled`].
async fn loop_enabled(applied: &plurx_core::store::AppliedView) -> Result<bool, StoreError> {
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        applied.setting(setting_keys::SHARING_ENABLED),
    )
    .await
    .map_err(|_| StoreError::Identity("sharing authority unavailable".into()))??;
    Ok(stored_switch(result.as_deref(), false))
}
/// The serving listener's switch lives in `settings`.
const LISTENER_WATCH: &[&str] = &["settings"];

/// When the serving listener next looks at the switch (A6 M3).
pub(crate) struct ListenerWake<'a> {
    serving: tokio::sync::watch::Receiver<crate::serving_fence::ServingState>,
    /// The first look waits one interval: the enable that opened the
    /// listener was read before any watch existed.
    watch: plurx_core::store::SharingWatch,
    arm: Box<dyn Fn() -> plurx_core::store::SharingWatch + Send + Sync + 'a>,
    looked: tokio::time::Instant,
    renew_at: tokio::time::Instant,
}

impl<'a> ListenerWake<'a> {
    fn new(
        serving: tokio::sync::watch::Receiver<crate::serving_fence::ServingState>,
        arm: Box<dyn Fn() -> plurx_core::store::SharingWatch + Send + Sync + 'a>,
    ) -> Self {
        let now = tokio::time::Instant::now();
        Self {
            serving,
            watch: plurx_core::store::SharingWatch::Interval,
            arm,
            looked: now,
            renew_at: now + Duration::from_secs(86_400 * 365),
        }
    }
}

impl SharingManager {
    /// Open an import's Cinema peer credential for a dispatch. A Plex import
    /// has no Cinema peer, so the answer is a typed protocol refusal (Plex
    /// plan §7), not an outage.
    fn peer_credential(
        &self,
        local: uuid::Uuid,
        import: &plurx_core::sharing::StoredImport,
    ) -> Result<ImportCredential, crate::sharing_client::PeerError> {
        if import.summary.kind != plurx_core::sharing::ImportKind::Cinema {
            return Err(crate::sharing_client::PeerError::ProtocolUnsupported);
        }
        ImportCredential::open(self, local, import)
            .map_err(|_| crate::sharing_client::PeerError::Unavailable)
    }
}

impl SharingManager {
    /// Dispatch only after B has committed its blocked owner and retained the
    /// Source request identity. A received Source handle must survive a later
    /// B revocation so the owning task can settle its physical obligation.
    pub(crate) async fn start_file_source(
        &self,
        state: &AppState,
        intent: &plurx_core::sharing_receiver_sessions::ReceiverSessionIntent,
        owner: &plurx_core::sharing_receiver_sessions::ReceiverPendingRenewal,
        request: ReceiverSourceStartRequest<'_>,
        retain_dispatch: impl FnOnce(
                &plurx_core::secrets::Secret,
                &str,
                &plurx_core::sharing::Endpoint,
            ) -> Result<(), crate::sharing_client::PeerError>
            + Send,
        mut retrying: impl FnMut(crate::sharing_client::StartRetry) -> bool + Send,
    ) -> Result<ReceiverSourceStartResult, ReceiverSourceStartError> {
        use crate::sharing_client::{PeerConnection, PeerError, StartRetry};
        use ReceiverStartReason as Reason;
        let ReceiverSourceStartRequest {
            request_json,
            connection_lifetime,
            clock,
            rejoin_window,
        } = request;
        let expected =
            receiver_source_request(intent, request_json).map_err(|_| Reason::RecordInvalid)?;
        if owner.incarnation_id != intent.recipe.source_request_id.to_string()
            || owner.owner_node_id != state.node_id
        {
            return Err(Reason::BindingMismatch.into());
        }
        let import = state
            .store
            .sharing_import(intent.scope.import_id)
            .await
            .map_err(|_| Reason::StoreUnavailable)?
            .ok_or(Reason::AuthorityAbsent)?;
        let summary = &import.summary;
        if summary.state != "active"
            || summary.source_server_id != intent.scope.source_server_id
            || summary.catalogue_epoch != intent.scope.catalogue_epoch
            || summary.lifecycle_generation != intent.scope.lifecycle_generation
            || summary.assignment_generation < intent.scope.assignment_generation
            || summary.endpoint_generation < intent.scope.endpoint_generation
            || summary.claim_id != intent.scope.claim_id
            || summary.remote_grant_id != Some(intent.scope.remote_grant_id)
        {
            return Err(Reason::AuthorityAbsent.into());
        }
        self.current_import(state, summary).await?;
        let local = state
            .store
            .sharing_identity(clock_ms())
            .await
            .map_err(|_| Reason::StoreUnavailable)?;
        let credential = self
            .peer_credential(local.server_id, &import)
            .map_err(|_| Reason::RecordInvalid)?;
        let source = plurx_core::sharing::SharingIdentity {
            server_id: expected.server_id,
            catalogue_epoch: expected.catalogue_epoch,
            created_at_ms: 0,
        };
        let (mut peer, identity) = PeerConnection::verified_with_lifetime(
            self,
            &summary.endpoints,
            &source,
            connection_lifetime,
        )
        .await?;
        // The viewer's clock crosses only to a Source that reads it (H2): an
        // older Source gets exactly today's Start.
        let clock =
            clock.filter(|_| identity.supports(crate::sharing_client::START_BUDGET_FEATURE));
        // The handshake can park. Reobserve the original login and committed
        // blocked owner immediately before the first non-idempotent send.
        let viewer = self
            .receiver_presend_authority(state, intent, owner, summary, None)
            .await?;
        // Retain cleanup authentication before the first send, including when
        // no Start response returns. The callback performs no await.
        let endpoint = peer
            .verified_endpoint()
            .ok_or(PeerError::IdentityMismatch)?
            .clone();
        retain_dispatch(&credential.credential, &viewer, &endpoint).map_err(|_| Reason::Stopped)?;
        // Durable before the first Start byte: a crash after this point must
        // still be able to authenticate the owed End. Only the exact live
        // owner can record it; a refusal or an uncertain commit sends nothing.
        let envelope = crate::http::shared_receiver_playback::seal_dispatch_capsule(
            &self.key,
            local.server_id,
            intent,
            &credential.credential,
            &viewer,
            &endpoint,
        )
        .map_err(|_| Reason::RecordInvalid)?;
        let authority = state
            .store
            .prepare_receiver_session_authority(intent.clone())
            .await
            .map_err(|_| Reason::StoreUnavailable)?
            .ok_or(Reason::AuthorityAbsent)?;
        let mut fresh_owner = owner.clone();
        fresh_owner.now_ms = clock_ms();
        fresh_owner.lease_expires_at_ms = fresh_owner.now_ms.saturating_add(30_000);
        match state
            .store
            .record_receiver_dispatch(
                &authority,
                &plurx_core::sharing_receiver_sessions::ReceiverDispatchRecord {
                    owner: fresh_owner,
                    envelope: envelope.clone(),
                },
            )
            .await
            .map_err(|_| Reason::StoreUnavailable)?
        {
            plurx_core::sharing_receiver_sessions::ReceiverSourceWrite::Applied
            | plurx_core::sharing_receiver_sessions::ReceiverSourceWrite::Replay => {}
            plurx_core::sharing_receiver_sessions::ReceiverSourceWrite::Refused => {
                return Err(Reason::WriteRefused.into());
            }
        }
        // One Start, re-posted with the same bytes on the same pinned
        // connection after each typed "not yet": the Source's retained entry
        // for this request is rejoined, never a second producer. The viewer's
        // clock bounds the re-posts by the attempt's fixed rejoin window, the
        // same instant its abandonment decision reads.
        let window = rejoin_window.filter(|_| clock.is_some());
        let reply = loop {
            match peer
                .file_start(
                    &credential.credential,
                    &expected,
                    &viewer,
                    request_json,
                    clock.map(crate::media_pool::CreateStartupBudget::viewer_remaining),
                )
                .await
            {
                Err(error) if clock.is_some() && StartRetry::from_peer(error).is_some() => {
                    let retry = StartRetry::from_peer(error).ok_or(error)?;
                    let wait = Duration::from_secs(retry.retry_after_secs);
                    let window = window.ok_or(PeerError::Unavailable)?;
                    if !retrying(retry) || tokio::time::Instant::now() + wait >= window {
                        return Err(error.into());
                    }
                    tokio::time::sleep(wait).await;
                    // A re-post is a new non-idempotent send (after `Busy`
                    // the Source made no entry): every check the first send
                    // passed is made again, and any failure ends the Start.
                    self.receiver_presend_authority(
                        state,
                        intent,
                        owner,
                        summary,
                        Some((&viewer, &envelope)),
                    )
                    .await?;
                    if !retrying(retry) {
                        return Err(error.into());
                    }
                }
                result => break result?,
            }
        };
        // Do not discard a known Source result after an await. Publication
        // repeats B authority; cleanup retains this handle independently.
        Ok(ReceiverSourceStartResult {
            summary: summary.clone(),
            credential: credential.credential,
            viewer_hash: viewer,
            endpoint,
            source: reply,
            receiver_presentation_affirmed: peer.receiver_presentation_affirmed(),
        })
    }

    /// Every check B makes before a non-idempotent Start send to the Source:
    /// sharing is on and the import is still this attempt's, the original
    /// login and the committed blocked owner are current (and renewed), and
    /// the viewer is still assigned to the library. Answers the viewer
    /// pseudonym. With `dispatched`, a re-post after a typed retry: the
    /// viewer must be the one the dispatch capsule sealed, and that dispatch
    /// record must still stand. Any failure refuses the send.
    async fn receiver_presend_authority(
        &self,
        state: &AppState,
        intent: &plurx_core::sharing_receiver_sessions::ReceiverSessionIntent,
        owner: &plurx_core::sharing_receiver_sessions::ReceiverPendingRenewal,
        summary: &plurx_core::sharing::ImportSummary,
        dispatched: Option<(&str, &plurx_core::secrets::SealedSecret)>,
    ) -> Result<String, ReceiverSourceStartError> {
        use ReceiverStartReason as Reason;
        if dispatched.is_some() {
            let current = state
                .store
                .sharing_import(intent.scope.import_id)
                .await
                .map_err(|_| Reason::StoreUnavailable)?
                .ok_or(Reason::AuthorityAbsent)?;
            if current.summary.state != "active"
                || current.summary.source_server_id != summary.source_server_id
                || current.summary.catalogue_epoch != summary.catalogue_epoch
                || current.summary.lifecycle_generation != summary.lifecycle_generation
                || current.summary.claim_id != summary.claim_id
                || current.summary.remote_grant_id != summary.remote_grant_id
            {
                return Err(Reason::AuthorityAbsent.into());
            }
        }
        self.current_import(state, summary).await?;
        let authority = state
            .store
            .prepare_receiver_session_authority(intent.clone())
            .await
            .map_err(|_| Reason::StoreUnavailable)?
            .ok_or(Reason::AuthorityAbsent)?;
        let mut fresh_owner = owner.clone();
        fresh_owner.now_ms = clock_ms();
        fresh_owner.lease_expires_at_ms = fresh_owner.now_ms.saturating_add(30_000);
        if !state
            .store
            .renew_pending_receiver_session(&authority, &fresh_owner)
            .await
            .map_err(|_| Reason::StoreUnavailable)?
        {
            return Err(Reason::WriteRefused.into());
        }
        let viewer = state
            .store
            .authorize_share_viewer(
                summary.id,
                intent.recipe.reference.library_id.clone(),
                intent.user_id,
            )
            .await
            .map_err(|_| Reason::StoreUnavailable)?
            .ok_or(Reason::AuthorityAbsent)?;
        if let Some((sealed_viewer, envelope)) = dispatched {
            if viewer != sealed_viewer {
                return Err(Reason::BindingMismatch.into());
            }
            match state
                .store
                .record_receiver_dispatch(
                    &authority,
                    &plurx_core::sharing_receiver_sessions::ReceiverDispatchRecord {
                        owner: fresh_owner,
                        envelope: envelope.clone(),
                    },
                )
                .await
                .map_err(|_| Reason::StoreUnavailable)?
            {
                plurx_core::sharing_receiver_sessions::ReceiverSourceWrite::Applied
                | plurx_core::sharing_receiver_sessions::ReceiverSourceWrite::Replay => {}
                plurx_core::sharing_receiver_sessions::ReceiverSourceWrite::Refused => {
                    return Err(Reason::WriteRefused.into());
                }
            }
        }
        Ok(viewer)
    }

    pub(crate) fn with_native_source_boot(mut self, boot: Option<uuid::Uuid>) -> Self {
        if let Some(boot) = boot {
            self.accepted_drivers =
                crate::sharing_connection_custody::AcceptedDriverRegistry::with_boot(boot);
        }
        self
    }

    pub fn new(
        key: Arc<CredentialKey>,
        key_directory: PathBuf,
        network: SharingNetworkConfig,
    ) -> Self {
        Self {
            network_invite_error: Mutex::new(None),
            network_invite_lock: tokio::sync::Mutex::new(()),
            network_observation: Mutex::new(Default::default()),
            network_swept: Mutex::new(Default::default()),
            departed_addresses: Mutex::new(None),
            departed_since: Mutex::new(Default::default()),
            network_holder_absent: Default::default(),
            network_holder_status: tokio::sync::Mutex::new(None),
            #[cfg(test)]
            network_fixture: Mutex::new(Default::default()),
            native_host: std::sync::atomic::AtomicBool::new(false),
            receiver_starts: Default::default(),
            accepted_drivers: Default::default(),
            key,
            key_directory,
            automatic_egress: RwLock::new(None),
            route: RwLock::default(),
            own_node_route: RwLock::new(None),
            own_node_lock: tokio::sync::Mutex::new(()),
            status: RwLock::new(SharingStatus {
                host_setup: Default::default(),
                source_activation_at_boot: None,
                source_activation_current: None,
                listener: "not_started",
                listener_address: network.bind.to_string(),
                certificate: None,
                certificate_renewal: "unknown",
                serve: "unknown",
                outbound: "unknown",
                tailscale_node_key_expiry: "unknown",
                topology_qualification: "pending",
                imports: Vec::new(),
                receiver_recovery: ReceiverRecoveryStatus::default(),
            }),
            network,
            lifetime: Mutex::new(None),
            catalogue_admission: Arc::new(CatalogueAdmission::default()),
            catalogue_cache: Mutex::new(CatalogueCache::default()),
            plex: Default::default(),
            plex_sessions: Default::default(),
            plex_marks: Default::default(),
            scope_control: Arc::new(tokio::sync::Semaphore::new(32)),
            wake: SharingWake::default(),
            receiver_recovery: Mutex::new(ReceiverRecoveryStatus::default()),
        }
    }
    // Read by the scope-saturation test, which runs on every platform.
    #[cfg(test)]
    pub(crate) fn scope_control_available(&self) -> usize {
        self.scope_control.available_permits()
    }
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn catalogue_cache_entries(&self) -> usize {
        self.catalogue_cache.lock().expect("cache").entries.len()
    }
    /// Advisory startup evidence only; never admission authority.
    pub fn observe_source_activation_at_boot(&self, ready: Option<bool>) {
        self.status
            .write()
            .expect("sharing status lock")
            .source_activation_at_boot = ready;
    }
    /// Read-only current layout observation; never admission authority or a
    /// replacement for the historical startup observation.
    pub fn observe_source_activation_current(&self, ready: Option<bool>) {
        self.status
            .write()
            .expect("sharing status lock")
            .source_activation_current = ready;
    }
    pub fn status(&self) -> SharingStatus {
        let mut status = self.status.read().expect("sharing status lock").clone();
        status.receiver_recovery = self
            .receiver_recovery
            .lock()
            .expect("receiver recovery status")
            .clone();
        status
    }
    pub fn disable_bodies(&self) {
        if let Some(token) = self
            .lifetime
            .lock()
            .expect("sharing lifetime lock")
            .as_ref()
        {
            token.cancel();
        }
    }
    /// The saved switch was written on this node. Disabling ends this node's
    /// bodies at once; enabling wakes both idle loops, so a local enable never
    /// waits out a poll that exists only for writes made on another node.
    pub fn enablement_written(&self, enabled: bool) {
        if enabled {
            self.wake.listener.notify_one();
            self.wake.claims.notify_one();
        } else {
            self.disable_bodies();
        }
    }
    fn begin_lifetime(&self) -> CancellationToken {
        let mut lifetime = self.lifetime.lock().expect("sharing lifetime lock");
        if lifetime
            .as_ref()
            .is_none_or(CancellationToken::is_cancelled)
        {
            *lifetime = Some(CancellationToken::new());
        }
        lifetime.as_ref().expect("new sharing lifetime").clone()
    }
    pub fn egress(&self) -> PinnedEgress {
        let nowhere =
            PinnedEgress::LocalAddress(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
        match self.carrier() {
            crate::sharing_route::Route::Host => {}
            crate::sharing_route::Route::Unresolved => return nowhere,
            // Until Cinema's own node is ready, no socket source exists:
            // never the host's network or a container's bridge.
            crate::sharing_route::Route::OwnNode => {
                return self
                    .own_node_route
                    .read()
                    .expect("own node route")
                    .clone()
                    .map_or(nowhere, PinnedEgress::OwnNode)
            }
        }
        // The historical default names a Linux interface. Native non-Linux
        // hosts discover their own Tailnet source address instead; explicit
        // local-address and alternative interface choices remain authoritative.
        if !cfg!(target_os = "linux")
            && matches!(&self.network.egress, SharingEgressConfig::Interface { name } if name == "tailscale0")
        {
            return PinnedEgress::LocalAddress(
                self.automatic_egress
                    .read()
                    .expect("automatic sharing egress")
                    .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)),
            );
        }
        match &self.network.egress {
            SharingEgressConfig::Interface { name } => PinnedEgress::Interface(name.clone()),
            SharingEgressConfig::LocalAddress { address } => PinnedEgress::LocalAddress(*address),
        }
    }
    pub(crate) fn host_directory(&self) -> PathBuf {
        self.key_directory
            .parent()
            .expect("node TLS directory parent")
            .join("sharing-host")
    }
    /// Where Cinema's own Tailscale node keeps its state and socket.
    pub(crate) fn own_node_directory(&self) -> PathBuf {
        self.key_directory
            .parent()
            .expect("node TLS directory parent")
            .join("sharing-node")
    }
    /// The directory that holds this server's own files.
    pub(crate) fn data_directory(&self) -> &std::path::Path {
        self.key_directory
            .parent()
            .expect("node TLS directory parent")
    }
    pub(crate) fn set_route(&self, saved: crate::sharing_route::Saved) {
        *self.route.write().expect("sharing route") = (saved.route(), saved);
        if saved.route() != crate::sharing_route::Route::OwnNode || saved.joining {
            *self.own_node_route.write().expect("own node route") = None;
        }
    }
    /// The saved choice could not be read: nothing is dialled until the
    /// owner chooses again.
    pub(crate) fn route_unresolved(&self) {
        *self.route.write().expect("sharing route") = (
            crate::sharing_route::Route::Unresolved,
            crate::sharing_route::Saved::HOST,
        );
    }
    pub(crate) fn route(&self) -> (crate::sharing_route::Route, crate::sharing_route::Saved) {
        *self.route.read().expect("sharing route")
    }
    /// What carries sharing now: during a switch that is still the host,
    /// until Cinema's own node has been ready once.
    pub(crate) fn carrier(&self) -> crate::sharing_route::Route {
        match self.route() {
            (crate::sharing_route::Route::OwnNode, saved) if saved.joining => {
                crate::sharing_route::Route::Host
            }
            (route, _) => route,
        }
    }
    /// The own node's control socket, when that node carries sharing.
    pub(crate) fn own_node_socket(&self) -> Option<PathBuf> {
        (self.carrier() == crate::sharing_route::Route::OwnNode)
            .then(|| self.own_node_directory().join("tailscaled.sock"))
    }
    pub(crate) fn observe_native_host(&self, native: bool) {
        self.native_host
            .store(native, std::sync::atomic::Ordering::Release);
    }
    pub(crate) fn native_host(&self) -> bool {
        self.native_host.load(std::sync::atomic::Ordering::Acquire)
    }
    pub(crate) fn observe_host_setup(
        &self,
        setup: crate::sharing_host::SetupStatus,
        ip: Option<std::net::IpAddr>,
        own_node_route: Option<NodeSocket>,
    ) {
        *self.own_node_route.write().expect("own node route") = own_node_route;
        *self
            .automatic_egress
            .write()
            .expect("automatic sharing egress") = ip;
        let mut status = self.status.write().expect("sharing status lock");
        status.serve = if setup.state == crate::sharing_host::SetupState::Ready {
            "configured"
        } else {
            "unknown"
        };
        status.host_setup = setup;
    }
    /// The listener's state is the only record of why peers are refused, so
    /// every change is logged with the state it left.
    fn listener_status(&self, status: &'static str) {
        let mut current = self.status.write().expect("sharing status lock");
        let previous = current.listener;
        if previous == status {
            return;
        }
        current.listener = status;
        drop(current);
        if status == "listening" {
            tracing::info!(target: "plurx::sharing", from = previous, to = status, "sharing listener status changed");
        } else {
            tracing::warn!(target: "plurx::sharing", from = previous, to = status, "sharing listener status changed");
        }
    }
    pub async fn run(self: Arc<Self>, state: AppState, shutdown: CancellationToken) {
        loop {
            if shutdown.is_cancelled() {
                self.disable_bodies();
                return;
            }
            match loop_enabled(&state.applied).await {
                Ok(false) => {
                    self.disable_bodies();
                    self.listener_status("disabled");
                }
                Err(_) => {
                    self.disable_bodies();
                    self.listener_status("authority_unavailable");
                }
                Ok(true) => {
                    let lifetime = self.begin_lifetime();
                    // The host profile stays loopback-only. The explicit Linux
                    // bridge profile is checked with its pinned local egress;
                    // host publication and forwarding remain deployment proofs.
                    if !self.network.listener_bind_is_allowed() {
                        self.listener_status("unqualified_listener_profile");
                    } else {
                        let directory = self.key_directory.clone();
                        let opened = tokio::task::spawn_blocking(move || {
                            LiveNodeTls::open(&directory, clock_ms() / 1000)
                        })
                        .await;
                        match opened {
                            Ok(Ok(identity)) => {
                                let identity = Arc::new(identity);
                                match tokio::net::TcpListener::bind(self.network.bind).await {
                                    Ok(listener) => {
                                        self.listener_status("listening");
                                        let stop = CancellationToken::new();
                                        let serve = crate::serve_http_listener(
                                            "sharing",
                                            SharingTlsListener::new(listener, identity.clone()),
                                            crate::http::sharing::peer_router(state.clone()),
                                            stop.clone().cancelled_owned(),
                                            crate::HttpTimeouts {
                                                shutdown_drain: Duration::ZERO,
                                                ..crate::HTTP_TIMEOUTS
                                            },
                                        );
                                        let observe = self.observe_listener(
                                            state.clone(),
                                            identity,
                                            lifetime,
                                            stop.clone(),
                                            shutdown.clone(),
                                        );
                                        tokio::pin!(serve, observe);
                                        tokio::select! {
                                            _ = &mut serve => { stop.cancel(); }
                                            _ = &mut observe => { stop.cancel(); let _ = serve.await; }
                                        }
                                    }
                                    Err(_) => self.listener_status("bind_unavailable"),
                                }
                            }
                            _ => {
                                self.listener_status("tls_unavailable");
                                self.status
                                    .write()
                                    .expect("sharing status lock")
                                    .certificate_renewal = "repair_required";
                            }
                        }
                    }
                }
            }
            if !self.listener_idle(&shutdown).await {
                self.disable_bodies();
                return;
            }
        }
    }
    /// The listener loop's pause between looks; false means shutdown.
    async fn listener_idle(&self, shutdown: &CancellationToken) -> bool {
        tokio::select! {
            () = shutdown.cancelled() => false,
            () = tokio::time::sleep(LISTENER_IDLE_POLL) => true,
            () = self.wake.listener.notified() => true,
        }
    }
    async fn observe_listener(
        &self,
        state: AppState,
        identity: Arc<LiveNodeTls>,
        lifetime: CancellationToken,
        stop: CancellationToken,
        shutdown: CancellationToken,
    ) {
        let mut next_renewal = tokio::time::Instant::now();
        let mut span = UnknownSpan::default();
        let mut wake = ListenerWake::new(
            state.cluster.subscribe_authority(),
            Box::new(|| state.cluster.watch(LISTENER_WATCH)),
        );
        loop {
            if let Ok((pin, expiry)) = identity.status() {
                self.status
                    .write()
                    .expect("sharing status lock")
                    .certificate = Some(CertificateStatus {
                    spki_sha256: pin,
                    expires_at_ms: expiry.saturating_mul(1000),
                });
            }
            if tokio::time::Instant::now() >= next_renewal {
                let node = identity.clone();
                let renewed =
                    tokio::task::spawn_blocking(move || node.renew(clock_ms() / 1000)).await;
                self.status
                    .write()
                    .expect("sharing status lock")
                    .certificate_renewal = if matches!(renewed, Ok(Ok(()))) {
                    "healthy"
                } else {
                    "repair_required"
                };
                next_renewal = tokio::time::Instant::now() + Duration::from_secs(3600);
            }
            wake.renew_at = next_renewal;
            let look = || enabled(state.store.as_ref());
            if !self
                .next_look(look, &mut span, &mut wake, &lifetime, &stop, &shutdown)
                .await
            {
                return;
            }
        }
    }
    /// The serving listener's pause and next look at the switch: when the
    /// switch's table changes or the serving fence moves, at most once a
    /// second (A6 M3). False means
    /// the listener is stopping; `stop` is already cancelled.
    ///
    /// A confirmed disable closes the listener at once. An unreadable switch
    /// is an outage of this node, not a disable: `enabled` is a linearizable
    /// read with a one-second deadline, and one slow quorum confirmation must
    /// not refuse every peer and end live shared bodies. The outage is
    /// resolved through the cluster layer's [`UnknownSpan`], the same
    /// [`crate::serving_fence::SessionGrace`] budget local sessions get; past
    /// it the listener closes and bodies end, so a node cut off from quorum
    /// cannot keep streaming after a disable written elsewhere. Admission
    /// never depends on this look: `peer_guard` reads the switch per request
    /// and refuses while it is unreadable. A listener is still first opened
    /// only after a confirmed enable.
    async fn next_look<Look, Read>(
        &self,
        mut look: Look,
        span: &mut UnknownSpan,
        wake: &mut ListenerWake<'_>,
        lifetime: &CancellationToken,
        stop: &CancellationToken,
        shutdown: &CancellationToken,
    ) -> bool
    where
        Look: FnMut() -> Read,
        Read: std::future::Future<Output = Result<bool, StoreError>>,
    {
        tokio::select! {
            () = shutdown.cancelled() => { self.disable_bodies(); stop.cancel(); return false; }
            () = lifetime.cancelled() => { stop.cancel(); return false; }
            () = wake.watch.changed() => {}
            Ok(()) = wake.serving.changed() => {}
            // The certificate's hourly renewal is the caller's; no look.
            () = tokio::time::sleep_until(wake.renew_at) => return true,
        }
        tokio::select! {
            () = shutdown.cancelled() => { self.disable_bodies(); stop.cancel(); return false; }
            () = lifetime.cancelled() => { stop.cancel(); return false; }
            () = tokio::time::sleep_until(wake.looked + Duration::from_secs(1)) => {}
        }
        // Re-armed before the look it follows.
        wake.watch = (wake.arm)();
        wake.looked = tokio::time::Instant::now();
        let serving = &mut wake.serving;
        let mut observed = match look().await {
            Ok(true) => SharingObservation::Current,
            Ok(false) => SharingObservation::Revoked,
            Err(error) => {
                tracing::warn!(target: "plurx::sharing", %error, "sharing switch unreadable; serving within the session grace");
                SharingObservation::Unknown
            }
        };
        if observed == SharingObservation::Unknown {
            self.listener_status("listening_switch_unreadable");
            let reread = || {
                let read = look();
                async move { SharingObservation::of_switch(read.await) }
            };
            let outcome = tokio::select! {
                outcome = span.resolve(
                    serving,
                    tokio::time::Instant::now(),
                    Duration::from_secs(1),
                    reread,
                    SharingObservation::is_unknown,
                ) => outcome,
                () = shutdown.cancelled() => { self.disable_bodies(); stop.cancel(); return false; }
                () = lifetime.cancelled() => { stop.cancel(); return false; }
            };
            observed = match outcome {
                SpanOutcome::Known(observed) => observed,
                SpanOutcome::Expired | SpanOutcome::Closed => {
                    self.listener_status("authority_unavailable");
                    self.disable_bodies();
                    stop.cancel();
                    return false;
                }
            };
        }
        match observed {
            SharingObservation::Current => {
                self.listener_status("listening");
                true
            }
            SharingObservation::Revoked
            | SharingObservation::Unknown
            | SharingObservation::Ending => {
                self.listener_status("disabled");
                self.disable_bodies();
                stop.cancel();
                false
            }
        }
    }
}

/// One owner's observation of its shared-library authority.
///
/// Only an affirmative read of the switch, a grant, its items or its files
/// is [`Self::Revoked`]. A read that errs or times out, and a member floor
/// that is not ready (what a leaderless window returns), is
/// [`Self::Unknown`]: an outage of this node, resolved through
/// [`UnknownSpan`], never a revocation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SharingObservation {
    /// The authority holds.
    Current,
    /// An affirmative read says the authority is gone.
    Revoked,
    /// The authority could not be read.
    Unknown,
    /// This owner is already stopping or retiring; nothing to decide.
    Ending,
}

impl SharingObservation {
    pub(crate) fn is_unknown(&self) -> bool {
        *self == Self::Unknown
    }
    /// The saved switch, read once: on is current, off is affirmative.
    pub(crate) fn of_switch(read: Result<bool, StoreError>) -> Self {
        Self::of_term(read)
    }
    /// A term that can revoke (the switch, a grant's items or files): `false`
    /// is an affirmative answer, an error is unknown.
    pub(crate) fn of_term<E>(read: Result<bool, E>) -> Self {
        match read {
            Ok(true) => Self::Current,
            Ok(false) => Self::Revoked,
            Err(_) => Self::Unknown,
        }
    }
    /// The sharing member floor never revokes: not ready is what a leaderless
    /// window, a stale heartbeat or a membership change in flight returns.
    pub(crate) fn of_floor<E>(read: Result<bool, E>) -> Self {
        match read {
            Ok(true) => Self::Current,
            Ok(false) | Err(_) => Self::Unknown,
        }
    }
}

/// Compare the complete retained client recipe; only the private Source
/// request UUID is replaced. This check precedes peer lookup and any send.
pub(crate) fn receiver_initial_request_supported(request_json: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(request_json) else {
        return false;
    };
    value.is_object()
        && [
            "previous_session_id",
            "control_sequence",
            "reopen_reason",
            "intent",
        ]
        .iter()
        .all(|key| value.get(key).is_none_or(serde_json::Value::is_null))
}

pub(crate) fn receiver_source_request(
    intent: &plurx_core::sharing_receiver_sessions::ReceiverSessionIntent,
    request_json: &str,
) -> Result<crate::http::hls::SourcePlaybackTarget, crate::sharing_client::PeerError> {
    use crate::sharing_client::PeerError;
    let recipe = &intent.recipe;
    if !receiver_initial_request_supported(&recipe.request_json) {
        return Err(PeerError::InvalidResponse);
    }
    let expected = crate::http::hls::SourcePlaybackTarget {
        server_id: recipe.reference.server_id,
        catalogue_epoch: recipe.reference.catalogue_epoch,
        library_id: recipe.reference.library_id.clone(),
        item_id: recipe.reference.item_id.clone(),
        file_id: recipe.file_id.clone(),
        revision: recipe.file_revision.clone(),
    };
    crate::http::validate_source_start_request(request_json.as_bytes(), &expected)
        .map_err(|_| PeerError::InvalidResponse)?;
    let wrapper: serde_json::Value =
        serde_json::from_str(request_json).map_err(|_| PeerError::InvalidResponse)?;
    let retained = receiver_private_session(recipe)?;
    if wrapper.get("session") != Some(&retained)
        || recipe.parent_login_hash != intent.login_hash
        || recipe.reference.import_id != intent.scope.import_id
        || recipe.reference.server_id != intent.scope.source_server_id
        || recipe.reference.catalogue_epoch != intent.scope.catalogue_epoch
        || recipe.lifecycle_generation != intent.scope.lifecycle_generation
        || intent.scope.libraries.as_slice() != [recipe.reference.library_id.clone()]
    {
        return Err(PeerError::InvalidResponse);
    }
    Ok(expected)
}

/// The canonical private Source Start wrapper for a retained recipe: the
/// original complete client request with only `request_id` and `playback_id`
/// replaced by B's private identities for this session. Ingress and crash recovery share it, so the
/// End a recovered owner sends names exactly the Start that was dispatched.
pub(crate) fn receiver_source_wrapper(
    recipe: &plurx_core::sharing_receiver_sessions::RemoteSourceRecipe,
) -> Result<String, crate::sharing_client::PeerError> {
    let target = crate::http::hls::SourcePlaybackTarget {
        server_id: recipe.reference.server_id,
        catalogue_epoch: recipe.reference.catalogue_epoch,
        library_id: recipe.reference.library_id.clone(),
        item_id: recipe.reference.item_id.clone(),
        file_id: recipe.file_id.clone(),
        revision: recipe.file_revision.clone(),
    };
    let session = receiver_private_session(recipe)?;
    Ok(serde_json::json!({"reference":target,"session":session}).to_string())
}

/// B's own playback identity for one shared session: the playback its Store
/// route belongs to and the playback of the Source session it dispatches.
///
/// Each B session is its own playback on both sides. A reopen (a quality,
/// audio or subtitle change, or a direct play moving to HLS) is a fresh Start
/// that must be published while the session it replaces still serves, and
/// both the B and the Source activation refuse a second current session for
/// one playback. The viewer's own playback id stays in the retained request:
/// it is what B groups one player's sessions by when the successor publishes
/// and supersedes its predecessor.
pub(crate) fn receiver_playback_id(
    recipe: &plurx_core::sharing_receiver_sessions::RemoteSourceRecipe,
) -> String {
    format!("shared-{}", recipe.source_request_id)
}

/// The complete retained request as the Source receives it: B's private
/// request and playback identities replace the viewer's.
fn receiver_private_session(
    recipe: &plurx_core::sharing_receiver_sessions::RemoteSourceRecipe,
) -> Result<serde_json::Value, crate::sharing_client::PeerError> {
    use crate::sharing_client::PeerError;
    let mut session: serde_json::Value =
        serde_json::from_str(&recipe.request_json).map_err(|_| PeerError::InvalidResponse)?;
    let object = session.as_object_mut().ok_or(PeerError::InvalidResponse)?;
    object.insert(
        "request_id".into(),
        recipe.source_request_id.to_string().into(),
    );
    object.insert("playback_id".into(), receiver_playback_id(recipe).into());
    Ok(session)
}

/// Versioned ciphertext payload retains the non-secret pairing identity after
/// the invitation envelope has been erased. It is never a response DTO.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportCredential {
    pub version: u8,
    #[serde(deserialize_with = "plurx_core::sharing::wire_secret")]
    pub credential: plurx_core::secrets::Secret,
    #[serde(deserialize_with = "plurx_core::sharing::canonical_uuid")]
    pub invitation_id: uuid::Uuid,
    pub started_at_ms: i64,
    pub recipient_name: String,
    pub claim_deadline_ms: i64,
    pub pending_expires_at_ms: Option<i64>,
}
impl ImportCredential {
    pub fn encode(
        secret: &plurx_core::secrets::Secret,
        invitation: uuid::Uuid,
        started_at_ms: i64,
        recipient_name: &str,
        claim_deadline_ms: i64,
        pending_expires_at_ms: Option<i64>,
    ) -> Result<plurx_core::secrets::Secret, StoreError> {
        #[derive(Serialize)]
        struct Wire<'a> {
            version: u8,
            credential: &'a str,
            invitation_id: uuid::Uuid,
            started_at_ms: i64,
            recipient_name: &'a str,
            claim_deadline_ms: i64,
            pending_expires_at_ms: Option<i64>,
        }
        serde_json::to_string(&Wire {
            version: 1,
            credential: secret.expose(),
            invitation_id: invitation,
            started_at_ms,
            recipient_name,
            claim_deadline_ms,
            pending_expires_at_ms,
        })
        .map(plurx_core::secrets::Secret::from_cleartext)
        .map_err(|_| StoreError::Identity("sharing credential unavailable".into()))
    }
    pub fn open(
        manager: &SharingManager,
        local: uuid::Uuid,
        import: &plurx_core::sharing::StoredImport,
    ) -> Result<Self, StoreError> {
        // A Plex import has no Cinema peer; its sealed payload is a refused
        // version too, but say so before decrypting.
        if import.summary.kind != plurx_core::sharing::ImportKind::Cinema {
            return Err(StoreError::Identity(
                "sharing credential unavailable".into(),
            ));
        }
        let secret = manager
            .key
            .open_sharing(
                plurx_core::secrets::SharingSecretPurpose::Credential,
                local,
                import.summary.id,
                &import.credential,
            )
            .map_err(|_| StoreError::Identity("sharing credential unavailable".into()))?;
        let decoded: Self = serde_json::from_str(secret.expose())
            .map_err(|_| StoreError::Identity("sharing credential unavailable".into()))?;
        if decoded.version != 1
            || decoded.started_at_ms < 0
            || decoded.claim_deadline_ms < decoded.started_at_ms
            || decoded
                .pending_expires_at_ms
                .is_some_and(|expiry| expiry < 0)
            || decoded.recipient_name.len() > 128
            || decoded.recipient_name.chars().any(char::is_control)
        {
            return Err(StoreError::Identity(
                "sharing credential unavailable".into(),
            ));
        }
        Ok(decoded)
    }
}
#[derive(serde::Deserialize)]
struct ClaimResponse {
    #[serde(deserialize_with = "plurx_core::sharing::canonical_uuid")]
    grant_id: uuid::Uuid,
    state: String,
    pending_expires_at_ms: i64,
    protocol_min: u8,
    protocol_max: u8,
}
#[derive(serde::Deserialize)]
struct GrantResponse {
    #[serde(deserialize_with = "plurx_core::sharing::canonical_uuid")]
    id: uuid::Uuid,
    #[serde(deserialize_with = "plurx_core::sharing::canonical_uuid")]
    recipient_server_id: uuid::Uuid,
    state: String,
    pending_expires_at_ms: i64,
    credential_generation: i64,
    protocol_min: u8,
    protocol_max: u8,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PeerEndpointManifest {
    #[serde(deserialize_with = "plurx_core::sharing::canonical_uuid")]
    server_id: uuid::Uuid,
    #[serde(deserialize_with = "plurx_core::sharing::canonical_uuid")]
    catalogue_epoch: uuid::Uuid,
    revision: i64,
    endpoints: Vec<plurx_core::sharing::Endpoint>,
}
/// What a Source's address list means for an import that has one already.
#[derive(Debug, PartialEq, Eq)]
enum Adoption {
    Newer,
    /// The same revision, of which this Cinema was sent only the first
    /// addresses before its update; now it takes the others too.
    Rest,
    Known,
}
impl PeerEndpointManifest {
    fn adoption(&self, import: &plurx_core::sharing::ImportSummary) -> Adoption {
        use plurx_core::sharing::OLDER_CINEMA_ENDPOINTS;
        let Some(observed) = import.observed_endpoint_revision else {
            return Adoption::Newer;
        };
        let first = self.endpoints.get(..OLDER_CINEMA_ENDPOINTS);
        if self.revision > observed {
            Adoption::Newer
        } else if self.revision == observed
            && self.endpoints.len() > OLDER_CINEMA_ENDPOINTS
            && first == Some(import.endpoints.as_slice())
        {
            Adoption::Rest
        } else {
            Adoption::Known
        }
    }
}
impl SharingManager {
    /// The end outbox: tell the Source that an import deleted here has ended.
    /// A `disabled` import that still holds its grant id has not been
    /// delivered yet; success, an already ended grant or a definitive
    /// credential refusal settles it. A Source that does not advertise
    /// [`crate::sharing_client::GRANT_END_FEATURE`] keeps it pending.
    /// Run the claim loop's next pass now (for example to deliver an end).
    pub(crate) fn wake_claims(&self) {
        self.wake.claims.notify_one();
    }
    pub(crate) async fn deliver_import_end(
        &self,
        state: &AppState,
        import: plurx_core::sharing::StoredImport,
    ) -> Result<bool, crate::sharing_client::PeerError> {
        use crate::sharing_client::{PeerConnection, PeerError, GRANT_END_FEATURE};
        use plurx_core::{secrets::SharingSecretPurpose, sharing::SharingIdentity};
        // A Plex server holds no Cinema grant: there is nothing to tell it,
        // and its random `remote_grant_id` names nothing at any peer.
        if import.summary.kind == plurx_core::sharing::ImportKind::Plex {
            return Ok(true);
        }
        let Some(grant) = import.summary.remote_grant_id else {
            return Ok(true);
        };
        if import.summary.state != "disabled" {
            return Ok(false);
        }
        let local = state
            .store
            .sharing_identity(clock_ms())
            .await
            .map_err(|_| PeerError::Unavailable)?;
        let credentials = self.peer_credential(local.server_id, &import)?;
        let source = SharingIdentity {
            server_id: import.summary.source_server_id,
            catalogue_epoch: import.summary.catalogue_epoch,
            created_at_ms: 0,
        };
        let (mut peer, identity) =
            PeerConnection::verified(self, &import.summary.endpoints, &source).await?;
        if !identity.supports(GRANT_END_FEATURE) {
            return Ok(false);
        }
        // A rotation interrupted by the delete may have moved the Source to
        // the replacement credential: offer both. Only when the pinned,
        // identity-verified Source refuses every credential this server holds
        // is the grant gone there.
        let mut offered = vec![credentials.credential];
        if let Some(sealed) = state
            .store
            .sharing_import_end_rotation(import.summary.id)
            .await
            .map_err(|_| PeerError::Unavailable)?
        {
            let clear = self
                .key
                .open_sharing(
                    SharingSecretPurpose::Rotation,
                    local.server_id,
                    import.summary.id,
                    &sealed,
                )
                .map_err(|_| PeerError::Unavailable)?;
            let replacement: ImportCredential =
                serde_json::from_str(clear.expose()).map_err(|_| PeerError::InvalidResponse)?;
            offered.push(replacement.credential);
        }
        for credential in &offered {
            match peer.end_grant(credential).await {
                Ok(_) => break,
                Err(PeerError::Authentication) => continue,
                Err(error) => return Err(error),
            }
        }
        state
            .store
            .settle_share_import_end(import.summary.id, grant)
            .await
            .map_err(|_| PeerError::Unavailable)?;
        Ok(true)
    }
    pub(crate) async fn refresh_active_import(
        &self,
        state: &AppState,
        import: plurx_core::sharing::StoredImport,
    ) -> Result<(), crate::sharing_client::PeerError> {
        use crate::sharing_client::{PeerConnection, PeerError};
        use plurx_core::sharing::{validate_endpoints, MutationOutcome, SharingIdentity};
        let local = state
            .store
            .sharing_identity(clock_ms())
            .await
            .map_err(|_| PeerError::Unavailable)?;
        let credentials = self.peer_credential(local.server_id, &import)?;
        let source = SharingIdentity {
            server_id: import.summary.source_server_id,
            catalogue_epoch: import.summary.catalogue_epoch,
            created_at_ms: 0,
        };
        let (mut peer, _) =
            PeerConnection::verified(self, &import.summary.endpoints, &source).await?;
        self.ensure_current(state, &import.summary).await?;
        let grant: GrantResponse = peer.grant(&credentials.credential).await?;
        if grant.recipient_server_id != local.server_id
            || Some(grant.id) != import.summary.remote_grant_id
        {
            return Err(PeerError::IdentityMismatch);
        }
        if grant.protocol_min > 1
            || grant.protocol_max < 1
            || grant.protocol_min > grant.protocol_max
        {
            return Err(PeerError::ProtocolUnsupported);
        }
        if matches!(grant.state.as_str(), "revoked" | "disabled") {
            // An authenticated, identity-matched answer that the grant ended:
            // the Source ended this share. Only the lifecycle CAS winner
            // writes the activity entry, so cluster nodes record it once.
            if state
                .store
                .end_share_import_by_source(
                    import.summary.id,
                    import.summary.lifecycle_generation,
                    clock_ms(),
                )
                .await
                .map_err(|_| PeerError::Unavailable)?
                == MutationOutcome::Applied
            {
                tracing::info!(
                    target: "plurx::sharing",
                    import_id = %import.summary.id,
                    "{} stopped sharing with you; its libraries were removed from this server",
                    import.summary.source_name
                );
            }
            return Ok(());
        }
        if grant.state != "active" {
            return Err(PeerError::Unavailable);
        }
        // Retried on the next refresh; the connection itself is fine.
        if let Err(error) = crate::sharing_first_viewer::assign(
            state,
            &import.summary,
            &mut peer,
            &credentials.credential,
        )
        .await
        {
            tracing::debug!(import_id = %import.summary.id, code = crate::http::sharing::peer_error_code(&error), "a share's first viewer is not assigned yet; retrying");
        }
        let mut manifest: PeerEndpointManifest = peer.endpoints(&credentials.credential).await?;
        if manifest.server_id != source.server_id
            || manifest.catalogue_epoch != source.catalogue_epoch
        {
            return Err(PeerError::IdentityMismatch);
        }
        validate_endpoints(&manifest.endpoints).map_err(|_| PeerError::InvalidResponse)?;
        if manifest.revision < 1 {
            return Err(PeerError::InvalidResponse);
        }
        manifest.endpoints =
            crate::sharing_handoff::storable_endpoints(state, manifest.endpoints).await;
        let revision = match manifest.adoption(&import.summary) {
            Adoption::Newer => Some(manifest.revision),
            Adoption::Rest => None,
            Adoption::Known => return Ok(()),
        };
        self.ensure_current(state, &import.summary).await?;
        let result = state
            .store
            .set_sharing_import_endpoints(
                import.summary.id,
                import.summary.endpoint_generation,
                manifest.endpoints,
                revision,
                clock_ms(),
            )
            .await
            .map_err(|_| PeerError::Unavailable)?;
        if result != MutationOutcome::Applied {
            return Err(PeerError::Unavailable);
        }
        Ok(())
    }
    async fn ensure_current(
        &self,
        state: &AppState,
        expected: &plurx_core::sharing::ImportSummary,
    ) -> Result<(), crate::sharing_client::PeerError> {
        self.current_import(state, expected)
            .await
            .map_err(|_| crate::sharing_client::PeerError::Unavailable)
    }
    /// Whether sharing is on and this import is still the one `expected`
    /// names, or which of this server's own checks says otherwise.
    async fn current_import(
        &self,
        state: &AppState,
        expected: &plurx_core::sharing::ImportSummary,
    ) -> Result<(), ReceiverStartReason> {
        if !kind_enabled(state.store.as_ref(), expected.kind)
            .await
            .map_err(|_| ReceiverStartReason::StoreUnavailable)?
        {
            return Err(ReceiverStartReason::AuthorityAbsent);
        }
        let current = tokio::time::timeout(
            Duration::from_secs(1),
            state.store.sharing_import(expected.id),
        )
        .await
        .map_err(|_| ReceiverStartReason::StoreUnavailable)?
        .map_err(|_| ReceiverStartReason::StoreUnavailable)?
        .ok_or(ReceiverStartReason::AuthorityAbsent)?;
        if current.summary.lifecycle_generation != expected.lifecycle_generation
            || current.summary.endpoint_generation != expected.endpoint_generation
            || current.summary.claim_id != expected.claim_id
            || !matches!(
                current.summary.state.as_str(),
                "claiming" | "pending" | "active"
            )
        {
            return Err(ReceiverStartReason::AuthorityAbsent);
        }
        Ok(())
    }
    /// A resume asked for from outside the claim loop follows a local import
    /// mutation (create, re-pair). The loop is woken so the import joins its
    /// schedule now, not at the poll that exists for imports written elsewhere.
    pub async fn resume_import(
        &self,
        state: &AppState,
        import: plurx_core::sharing::StoredImport,
    ) -> Result<(), crate::sharing_client::PeerError> {
        let result = self.resume_claim(state, import).await;
        self.wake.claims.notify_one();
        result
    }
    async fn resume_claim(
        &self,
        state: &AppState,
        import: plurx_core::sharing::StoredImport,
    ) -> Result<(), crate::sharing_client::PeerError> {
        use crate::sharing_client::{PeerConnection, PeerError};
        use plurx_core::{
            secrets::{Secret, SharingSecretPurpose},
            sharing::*,
        };
        let authority_error = |_| PeerError::Unavailable;
        if !enabled(state.store.as_ref())
            .await
            .map_err(authority_error)?
        {
            return Err(PeerError::Unavailable);
        }
        let local = state
            .store
            .sharing_identity(clock_ms())
            .await
            .map_err(authority_error)?;
        let source = SharingIdentity {
            server_id: import.summary.source_server_id,
            catalogue_epoch: import.summary.catalogue_epoch,
            created_at_ms: 0,
        };
        let credentials =
            ImportCredential::open(self, local.server_id, &import).map_err(authority_error)?;
        let now = clock_ms();
        if now
            >= credentials
                .pending_expires_at_ms
                .unwrap_or(credentials.claim_deadline_ms)
        {
            state
                .store
                .fail_current_share_claim(
                    import.summary.id,
                    import.summary.claim_id,
                    import.summary.lifecycle_generation,
                    now,
                )
                .await
                .map_err(authority_error)?;
            return Ok(());
        }
        let (mut peer, _) =
            PeerConnection::verified(self, &import.summary.endpoints, &source).await?;
        self.ensure_current(state, &import.summary).await?;
        let (grant_id, grant_state, expires, min, max) = if let Some(envelope) = &import.claim {
            let secret = self
                .key
                .open_sharing(
                    SharingSecretPurpose::Claim,
                    local.server_id,
                    import.summary.id,
                    envelope,
                )
                .map_err(|_| PeerError::Unavailable)?;
            let invitation = Invitation::parse(&secret).map_err(authority_error)?;
            #[derive(Serialize)]
            struct Request<'a> {
                invitation_id: uuid::Uuid,
                invitation_secret: &'a str,
                claim_id: uuid::Uuid,
                recipient_server_id: uuid::Uuid,
                recipient_name: &'a str,
                grant_credential: &'a str,
            }
            let name = &credentials.recipient_name;
            let payload = Secret::from_cleartext(
                serde_json::to_string(&Request {
                    invitation_id: invitation.id,
                    invitation_secret: invitation.secret.expose(),
                    claim_id: import.summary.claim_id,
                    recipient_server_id: local.server_id,
                    recipient_name: name,
                    grant_credential: credentials.credential.expose(),
                })
                .map_err(|_| PeerError::InvalidResponse)?,
            );
            match peer.claim::<ClaimResponse>(&payload).await {
                Ok(response) => (
                    response.grant_id,
                    response.state,
                    response.pending_expires_at_ms,
                    response.protocol_min,
                    response.protocol_max,
                ),
                Err(PeerError::Rejected(
                    axum::http::StatusCode::GONE
                    | axum::http::StatusCode::NOT_FOUND
                    | axum::http::StatusCode::CONFLICT,
                )) => {
                    state
                        .store
                        .fail_current_share_claim(
                            import.summary.id,
                            import.summary.claim_id,
                            import.summary.lifecycle_generation,
                            now,
                        )
                        .await
                        .map_err(authority_error)?;
                    return Ok(());
                }
                Err(error) => return Err(error),
            }
        } else {
            let response: GrantResponse = peer.grant(&credentials.credential).await?;
            if response.recipient_server_id != local.server_id
                || Some(response.id) != import.summary.remote_grant_id
            {
                return Err(PeerError::IdentityMismatch);
            }
            (
                response.id,
                response.state,
                response.pending_expires_at_ms,
                response.protocol_min,
                response.protocol_max,
            )
        };
        if min > 1 || max < 1 || min > max {
            return Err(PeerError::ProtocolUnsupported);
        }
        if !enabled(state.store.as_ref())
            .await
            .map_err(authority_error)?
        {
            return Err(PeerError::Unavailable);
        }
        if credentials
            .pending_expires_at_ms
            .is_some_and(|confirmed| confirmed != expires)
        {
            return Err(PeerError::InvalidResponse);
        }
        match grant_state.as_str() {
            "active" | "pending" if grant_state == "active" || expires > now => {
                let clear = ImportCredential::encode(
                    &credentials.credential,
                    credentials.invitation_id,
                    credentials.started_at_ms,
                    &credentials.recipient_name,
                    credentials.claim_deadline_ms,
                    Some(expires),
                )
                .map_err(authority_error)?;
                let sealed = self
                    .key
                    .seal_sharing(
                        SharingSecretPurpose::Credential,
                        local.server_id,
                        import.summary.id,
                        clear.expose(),
                    )
                    .map_err(|_| PeerError::Unavailable)?;
                let result = state
                    .store
                    .settle_share_import_response(ImportClaimReceipt {
                        import_id: import.summary.id,
                        claim_id: import.summary.claim_id,
                        lifecycle_generation: import.summary.lifecycle_generation,
                        grant_id,
                        active: grant_state == "active",
                        credential: sealed,
                        now_ms: clock_ms(),
                    })
                    .await
                    .map_err(authority_error)?;
                if result != MutationOutcome::Applied {
                    return Err(PeerError::Unavailable);
                }
            }
            "pending" | "expired" | "revoked" | "disabled" => {
                state
                    .store
                    .fail_current_share_claim(
                        import.summary.id,
                        import.summary.claim_id,
                        import.summary.lifecycle_generation,
                        clock_ms(),
                    )
                    .await
                    .map_err(authority_error)?;
            }
            _ => return Err(PeerError::InvalidResponse),
        }
        Ok(())
    }
    pub async fn claim_loop(self: Arc<Self>, state: AppState, shutdown: CancellationToken) {
        use futures_util::{stream::FuturesUnordered, StreamExt};
        // Attempts, next due time, and the lifecycle generation the schedule
        // belongs to: a re-paired import is a new claim and does not inherit
        // its predecessor's backoff.
        let mut retry =
            std::collections::HashMap::<uuid::Uuid, (u32, tokio::time::Instant, i64)>::new();
        // When the end of each deleted import is next offered to its Source.
        let mut end_due = std::collections::HashMap::<uuid::Uuid, tokio::time::Instant>::new();
        loop {
            if shutdown.is_cancelled() {
                return;
            }
            // Known only after a pass that read the imports; otherwise the
            // loop sleeps the bounded poll, never on a stale schedule.
            let idle_watch = state.cluster.watch(&["settings", "sharing_imports"]);
            let mut known_empty = false;
            let mut next_due = None;
            let enabled = loop_enabled(&state.applied).await;
            if matches!(enabled, Ok(false)) {
                known_empty = true;
            }
            if matches!(enabled, Ok(true)) {
                if let Ok(imports) = state.store.sharing_imports().await {
                    // Claims, rotation, refresh and end delivery are the
                    // Cinema peer protocol; Plex imports have no peer.
                    let imports: Vec<_> = imports
                        .into_iter()
                        .filter(|import| import.kind == plurx_core::sharing::ImportKind::Cinema)
                        .collect();
                    known_empty = imports.is_empty();
                    self.status
                        .write()
                        .expect("sharing status lock")
                        .imports
                        .retain(|observation| {
                            imports.iter().any(|import| {
                                import.id == observation.import_id
                                    && import.state == "active"
                                    && import.lifecycle_generation
                                        == observation.lifecycle_generation
                                    && import.endpoint_generation == observation.endpoint_generation
                            })
                        });
                    retry.retain(|id, (_, _, generation)| {
                        imports.iter().any(|import| {
                            import.id == *id
                                && import.lifecycle_generation == *generation
                                && matches!(
                                    import.state.as_str(),
                                    "claiming" | "pending" | "active"
                                )
                        })
                    });
                    let ends: Vec<uuid::Uuid> = imports
                        .iter()
                        .filter(|i| i.state == "disabled" && i.remote_grant_id.is_some())
                        .map(|i| i.id)
                        .collect();
                    end_due.retain(|id, _| ends.contains(id));
                    let mut requests = FuturesUnordered::new();
                    let state = &state;
                    let manager = &self;
                    for summary in imports.into_iter().filter(|import| {
                        matches!(import.state.as_str(), "claiming" | "pending" | "active")
                    }) {
                        if retry
                            .get(&summary.id)
                            .is_some_and(|(_, due, _)| *due > tokio::time::Instant::now())
                        {
                            continue;
                        }
                        let id = summary.id;
                        let generation = summary.lifecycle_generation;
                        let observed =
                            (summary.state == "active").then_some(ImportTransportStatus {
                                import_id: id,
                                lifecycle_generation: summary.lifecycle_generation,
                                endpoint_generation: summary.endpoint_generation,
                                checked_at_ms: 0,
                                connection: "unknown",
                            });
                        requests.push(async move {
                            let result = match state.store.sharing_import(id).await {
                                Ok(Some(import)) if import.summary.state == "active" => {
                                    match manager.resume_rotation(state, import, false).await {
                                        Ok(()) => match state.store.sharing_import(id).await {
                                            Ok(Some(current))
                                                if current.summary.state == "active" =>
                                            {
                                                manager.refresh_active_import(state, current).await
                                            }
                                            _ => Err(crate::sharing_client::PeerError::Unavailable),
                                        },
                                        Err(error) => Err(error),
                                    }
                                }
                                Ok(Some(import)) => manager.resume_claim(state, import).await,
                                _ => Err(crate::sharing_client::PeerError::Unavailable),
                            };
                            (id, generation, result, observed)
                        });
                    }
                    loop {
                        tokio::select! {
                            ()=shutdown.cancelled()=>return,
                            completed=requests.next()=>match completed {
                                Some((id,generation,result,observed))=> {
                                    let active = observed.is_some();
                                    if let Some(mut observation) = observed {
                                        use crate::sharing_client::PeerError;
                                        observation.checked_at_ms = clock_ms();
                                        observation.connection = match &result {
                                            Ok(()) => "responding",
                                            Err(PeerError::IdentityMismatch) => "identity_mismatch",
                                            Err(PeerError::Authentication) => "credential_rejected",
                                            Err(PeerError::ProtocolUnsupported) => "protocol_unsupported",
                                            Err(PeerError::InvalidResponse) => "invalid_response",
                                            _ => "unavailable",
                                        };
                                        let mut status = self.status.write().expect("sharing status lock");
                                        let previous = status.imports.iter().find(|old| old.import_id == id).map(|old| old.connection);
                                        if previous != Some(observation.connection) {
                                            if observation.connection == "responding" {
                                                tracing::info!(import_id = %id, connection = observation.connection, previous = previous.unwrap_or("unknown"), "shared library source connection changed");
                                            } else {
                                                tracing::warn!(import_id = %id, connection = observation.connection, previous = previous.unwrap_or("unknown"), "shared library source connection changed; open Settings → Sharing and choose Check connection for the cause");
                                            }
                                        }
                                        status.imports.retain(|old| old.import_id != id);
                                        if status.imports.len() < 32 { status.imports.push(observation); }
                                    } else {
                                        let failures = retry.get(&id).map_or(0, |(attempts, _, _)| *attempts);
                                        match &result {
                                            Err(error) if failures == 0 => tracing::warn!(import_id = %id, phase = "claim", code = crate::http::sharing::peer_error_code(error), "shared library pairing request could not reach the source; retrying"),
                                            Ok(()) if failures > 0 => tracing::info!(import_id = %id, phase = "claim", failures, "shared library pairing request reached the source"),
                                            _ => {}
                                        }
                                    }
                                    let attempts=if result.is_ok(){0}else{retry.get(&id).map_or(1,|(attempts,_,_)|attempts.saturating_add(1))};
                                    retry.insert(id,(attempts,tokio::time::Instant::now()+claim_retry_delay(attempts,active),generation));
                                },
                                None=>break,
                            }
                        }
                    }
                    // At most four ends per pass, so unreachable Sources cannot
                    // hold the claim loop for long; the rest wait their turn.
                    let due_now: Vec<_> = ends
                        .into_iter()
                        .filter(|id| {
                            end_due
                                .get(id)
                                .is_none_or(|due| *due <= tokio::time::Instant::now())
                        })
                        .take(4)
                        .collect();
                    for id in due_now {
                        let now = tokio::time::Instant::now();
                        if end_due.get(&id).is_some_and(|due| *due > now) {
                            continue;
                        }
                        end_due.insert(id, now + ENDED_IMPORT_RETRY);
                        if let Ok(Some(import)) = state.store.sharing_import(id).await {
                            if let Err(error) = manager.deliver_import_end(state, import).await {
                                tracing::debug!(import_id = %id, code = crate::http::sharing::peer_error_code(&error), "ended share not yet delivered to its source; retrying");
                            }
                        }
                    }
                    next_due = retry.values().map(|(_, due, _)| *due).min();
                }
            }
            if known_empty && idle_watch.unchanged() {
                tokio::select! {
                    () = shutdown.cancelled() => return,
                    () = idle_watch.changed() => {},
                    () = self.wake.claims.notified() => {},
                }
                continue;
            }
            if !self.claims_idle(next_due, &shutdown).await {
                return;
            }
        }
    }
    /// The claim loop's sleep: until the earliest import is due, a local
    /// enable or import mutation, or the bounded poll, whichever comes first.
    /// False means shutdown.
    async fn claims_idle(
        &self,
        next_due: Option<tokio::time::Instant>,
        shutdown: &CancellationToken,
    ) -> bool {
        let poll = tokio::time::Instant::now() + CLAIM_IDLE_POLL;
        let until = next_due.map_or(poll, |due| due.min(poll));
        tokio::select! {
            () = shutdown.cancelled() => false,
            () = tokio::time::sleep_until(until) => true,
            () = self.wake.claims.notified() => true,
        }
    }
}
/// How often a deleted import's end is offered again to an unreachable or
/// not yet upgraded Source.
const ENDED_IMPORT_RETRY: Duration = Duration::from_secs(300);
/// How long an import waits after a pass before it is looked at again.
/// Failures back off from 10 s to a 60 s ceiling, jittered so the fleet does
/// not retry a lost peer in step. A claim still in flight is followed every
/// 5 s; a responding active import waits [`ACTIVE_IMPORT_REFRESH`].
fn claim_retry_delay(attempts: u32, active: bool) -> Duration {
    if attempts == 0 {
        return if active {
            ACTIVE_IMPORT_REFRESH
        } else {
            Duration::from_secs(5)
        };
    }
    let seconds = (5u64.saturating_mul(1u64 << attempts.min(4))).min(60);
    let jitter = uuid::Uuid::new_v4().as_u128() as u64 % 1000;
    Duration::from_millis(seconds * 1000 + jitter)
}
impl SharingManager {
    pub async fn resume_rotation(
        &self,
        state: &AppState,
        import: plurx_core::sharing::StoredImport,
        start: bool,
    ) -> Result<(), crate::sharing_client::PeerError> {
        use crate::sharing_client::{PeerConnection, PeerError};
        use plurx_core::{
            secrets::{Secret, SharingSecretPurpose},
            sharing::*,
        };
        let unavailable = |phase: &'static str| {
            move |_| {
                tracing::warn!(phase, "sharing rotation failed");
                PeerError::Unavailable
            }
        };
        if !enabled(state.store.as_ref())
            .await
            .map_err(unavailable("enabled"))?
        {
            return Err(PeerError::Unavailable);
        }
        let mut rotation = state
            .store
            .sharing_import_rotation(import.summary.id)
            .await
            .map_err(unavailable("load_rotation"))?;
        if rotation.is_none() && !start {
            return Ok(());
        }
        let grant_id = import
            .summary
            .remote_grant_id
            .ok_or(PeerError::InvalidResponse)?;
        let local = state
            .store
            .sharing_identity(clock_ms())
            .await
            .map_err(unavailable("identity"))?;
        let current = ImportCredential::open(self, local.server_id, &import)
            .map_err(unavailable("open_current_credential"))?;
        if rotation.is_none() {
            let secret = new_secret().map_err(unavailable("new_credential"))?;
            let payload = ImportCredential::encode(
                &secret,
                current.invitation_id,
                current.started_at_ms,
                &current.recipient_name,
                current.claim_deadline_ms,
                current.pending_expires_at_ms,
            )
            .map_err(unavailable("encode_credential"))?;
            let sealed = self
                .key
                .seal_sharing(
                    SharingSecretPurpose::Rotation,
                    local.server_id,
                    import.summary.id,
                    payload.expose(),
                )
                .map_err(|_| PeerError::Unavailable)?;
            let result = state
                .store
                .begin_share_import_rotation(ImportRotation {
                    import_id: import.summary.id,
                    request_id: uuid::Uuid::new_v4(),
                    credential: sealed,
                    lifecycle_generation: import.summary.lifecycle_generation,
                    now_ms: clock_ms(),
                })
                .await
                .map_err(unavailable("begin_rotation"))?;
            if result != MutationOutcome::Applied {
                return Err(PeerError::Rejected(axum::http::StatusCode::CONFLICT));
            }
            rotation = state
                .store
                .sharing_import_rotation(import.summary.id)
                .await
                .map_err(unavailable("reload_rotation"))?;
        }
        let rotation = rotation.ok_or(PeerError::Unavailable)?;
        if rotation.expires_at_ms <= clock_ms() {
            return Err(PeerError::Rejected(axum::http::StatusCode::GONE));
        }
        let replacement = self
            .key
            .open_sharing(
                SharingSecretPurpose::Rotation,
                local.server_id,
                import.summary.id,
                &rotation.credential,
            )
            .map_err(|_| PeerError::Unavailable)?;
        let replacement_credential: ImportCredential =
            serde_json::from_str(replacement.expose()).map_err(|_| PeerError::InvalidResponse)?;
        let source = SharingIdentity {
            server_id: import.summary.source_server_id,
            catalogue_epoch: import.summary.catalogue_epoch,
            created_at_ms: 0,
        };
        let (mut peer, _) = PeerConnection::verified(self, &import.summary.endpoints, &source)
            .await
            .inspect_err(|error| {
                tracing::warn!(?error, phase = "verify_peer", "sharing rotation failed");
            })?;
        self.ensure_current(state, &import.summary)
            .await
            .inspect_err(|error| {
                tracing::warn!(?error, phase = "current_import", "sharing rotation failed");
            })?;
        // Status is the only request allowed with the old credential after a
        // committed swap. Try recovery before issuing another mutation.
        let already = peer
            .rotation_status(&current.credential, rotation.request_id, grant_id)
            .await
            .ok()
            .is_some_and(|response| {
                response.get("confirmed") == Some(&serde_json::Value::Bool(true))
            });
        if !already {
            #[derive(Serialize)]
            struct Request<'a> {
                request_id: uuid::Uuid,
                grant_credential: &'a str,
            }
            let payload = Secret::from_cleartext(
                serde_json::to_string(&Request {
                    request_id: rotation.request_id,
                    grant_credential: replacement_credential.credential.expose(),
                })
                .map_err(|_| PeerError::InvalidResponse)?,
            );
            peer.rotate(&current.credential, &payload)
                .await
                .inspect_err(|error| {
                    tracing::warn!(?error, phase = "peer_swap", "sharing rotation failed");
                })?;
        }
        let confirmed: GrantResponse = peer
            .grant(&replacement_credential.credential)
            .await
            .inspect_err(|error| {
                tracing::warn!(
                    ?error,
                    phase = "confirm_replacement",
                    "sharing rotation failed"
                );
            })?;
        if confirmed.id != grant_id
            || confirmed.recipient_server_id != local.server_id
            || confirmed.state != "active"
            || confirmed.credential_generation < 2
        {
            return Err(PeerError::IdentityMismatch);
        }
        if confirmed.protocol_min > 1
            || confirmed.protocol_max < 1
            || confirmed.protocol_min > confirmed.protocol_max
        {
            return Err(PeerError::ProtocolUnsupported);
        }
        let sealed = self
            .key
            .seal_sharing(
                SharingSecretPurpose::Credential,
                local.server_id,
                import.summary.id,
                replacement.expose(),
            )
            .map_err(|_| PeerError::Unavailable)?;
        if !enabled(state.store.as_ref())
            .await
            .map_err(unavailable("enabled_before_commit"))?
        {
            return Err(PeerError::Unavailable);
        }
        if state
            .store
            .commit_share_import_rotation(
                import.summary.id,
                rotation.request_id,
                import.summary.lifecycle_generation,
                confirmed.credential_generation,
                sealed,
                clock_ms(),
            )
            .await
            .map_err(unavailable("commit_rotation"))?
            != MutationOutcome::Applied
        {
            return Err(PeerError::Rejected(axum::http::StatusCode::CONFLICT));
        }
        Ok(())
    }
}

/// One read per import at a time. A page asks for several of one Source's lists
/// at once, so a second read waits its turn; it waits only `CATALOGUE_TURN`, and
/// only `CATALOGUE_WAITERS` may, so an unavailable import cannot build a queue.
struct CatalogueAdmission {
    imports: Mutex<std::collections::BTreeSet<uuid::Uuid>>,
    global: Arc<tokio::sync::Semaphore>,
    waiters: tokio::sync::Semaphore,
    released: tokio::sync::Notify,
}
/// Longer than a healthy Source takes over the reads one page asks for.
const CATALOGUE_TURN: Duration = Duration::from_secs(3);
const CATALOGUE_WAITERS: usize = 32;
impl Default for CatalogueAdmission {
    fn default() -> Self {
        Self {
            imports: Mutex::new(Default::default()),
            global: Arc::new(tokio::sync::Semaphore::new(4)),
            waiters: tokio::sync::Semaphore::new(CATALOGUE_WAITERS),
            released: tokio::sync::Notify::new(),
        }
    }
}
struct CataloguePermit {
    admission: Arc<CatalogueAdmission>,
    import: uuid::Uuid,
    global: Option<tokio::sync::OwnedSemaphorePermit>,
}
impl Drop for CataloguePermit {
    fn drop(&mut self) {
        self.admission
            .imports
            .lock()
            .expect("catalogue admission")
            .remove(&self.import);
        // Both are free before a waiter looks again.
        drop(self.global.take());
        self.admission.released.notify_waiters();
    }
}
impl CatalogueAdmission {
    fn acquire(
        self: &Arc<Self>,
        import: uuid::Uuid,
    ) -> Result<CataloguePermit, crate::sharing_client::PeerError> {
        // Reserve the import first; cancellation and every early refusal drop it.
        let mut imports = self.imports.lock().expect("catalogue admission");
        // A read already in flight for this import (or a full global pool)
        // is a short local wait, typed as one, never a refusal.
        let busy = || crate::sharing_client::PeerError::Busy {
            retry_after_secs: 1,
        };
        if imports.contains(&import) {
            return Err(busy());
        }
        let global = self
            .global
            .clone()
            .try_acquire_owned()
            .map_err(|_| busy())?;
        imports.insert(import);
        drop(imports);
        Ok(CataloguePermit {
            admission: self.clone(),
            import,
            global: Some(global),
        })
    }

    /// Takes the import's turn, waiting for the read that has it.
    async fn turn(
        self: &Arc<Self>,
        import: uuid::Uuid,
    ) -> Result<CataloguePermit, crate::sharing_client::PeerError> {
        let busy = match self.acquire(import) {
            Err(busy) => busy,
            permit => return permit,
        };
        let Ok(_waiter) = self.waiters.try_acquire() else {
            return Err(busy);
        };
        tokio::time::timeout(CATALOGUE_TURN, async {
            loop {
                // Listening starts before the look, so a release between the
                // two is not missed.
                let released = self.released.notified();
                tokio::pin!(released);
                released.as_mut().enable();
                if let Ok(permit) = self.acquire(import) {
                    return permit;
                }
                released.await;
            }
        })
        .await
        .map_err(|_| busy)
    }
}

#[derive(Serialize)]
pub(crate) enum CatalogueRead {
    Libraries,
    Page {
        library: plurx_core::sharing::SourceId,
        parent: Option<plurx_core::sharing::SourceId>,
        q: String,
        cursor: Option<String>,
        limit: usize,
        /// Root-list order. Used only with a Source that advertises browse
        /// v2; any other Source answers in title order, which the reply
        /// shows by carrying no `total`.
        sort: plurx_core::sharing_catalogue::CatalogueSort,
    },
    Batch(plurx_core::sharing_catalogue::MetadataBatch),
    Item(plurx_core::sharing::SourceId),
}
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum CatalogueReply {
    Libraries(Vec<plurx_core::store::sharing_catalogue_source::SourceLibrary>),
    Page(plurx_core::sharing_catalogue::CataloguePeerPage),
    Batch(plurx_core::sharing_catalogue::CataloguePeerBatch),
    Item(plurx_core::sharing_catalogue_details::SourceItemDetails),
}
impl CatalogueReply {
    fn items(&self) -> Vec<&plurx_core::sharing_catalogue::SourceCatalogueItem> {
        match self {
            Self::Libraries(_) => vec![],
            Self::Item(details) => vec![&details.item],
            Self::Page(page) => page.items.iter().collect(),
            Self::Batch(batch) => batch
                .items
                .iter()
                .filter_map(|entry| entry.item.as_ref())
                .collect(),
        }
    }
}
/// The whole of one receiver catalogue read, connection included.
const CATALOGUE_DEADLINE: Duration = Duration::from_secs(8);
// Bytes are boxed in an Arc, so the charged payload has no spare Vec capacity.
// Cache hits never substitute for a fresh Source read or receiver authority.
const CATALOGUE_CACHE_BYTES: usize = 32 * 1024 * 1024;
const CATALOGUE_CACHE_TTL: Duration = Duration::from_secs(30);
const CATALOGUE_CACHE_ENTRIES: usize = 2048;
struct CachedCatalogue {
    bytes: Arc<[u8]>,
    inserted: std::time::Instant,
    touched: u64,
}
#[derive(Default)]
struct CatalogueCache {
    entries: std::collections::BTreeMap<[u8; 32], CachedCatalogue>,
    bytes: usize,
    tick: u64,
}
impl CatalogueCache {
    fn remove(&mut self, key: &[u8; 32]) {
        if let Some(entry) = self.entries.remove(key) {
            self.bytes -= entry.bytes.len() + 256;
        }
    }
    fn fresh(&mut self, key: &[u8; 32], now: std::time::Instant) -> Option<Arc<[u8]>> {
        if self
            .entries
            .get(key)
            .is_some_and(|v| now.saturating_duration_since(v.inserted) >= CATALOGUE_CACHE_TTL)
        {
            self.remove(key);
        }
        self.tick = self.tick.checked_add(1).unwrap_or_else(|| {
            self.entries.clear();
            self.bytes = 0;
            0
        });
        let entry = self.entries.get_mut(key)?;
        entry.touched = self.tick;
        Some(entry.bytes.clone())
    }
    fn remember(&mut self, key: [u8; 32], bytes: Vec<u8>, now: std::time::Instant) {
        self.remove(&key);
        let charge = bytes.len() + 256;
        if bytes.len() > 4 * 1024 * 1024 || charge > CATALOGUE_CACHE_BYTES {
            return;
        }
        let expired = self
            .entries
            .iter()
            .filter(|(_, e)| now.saturating_duration_since(e.inserted) >= CATALOGUE_CACHE_TTL)
            .map(|(k, _)| *k)
            .collect::<Vec<_>>();
        for key in expired {
            self.remove(&key);
        }
        while self.bytes + charge > CATALOGUE_CACHE_BYTES
            || self.entries.len() >= CATALOGUE_CACHE_ENTRIES
        {
            let Some(key) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.touched)
                .map(|(k, _)| *k)
            else {
                return;
            };
            self.remove(&key);
        }
        self.tick = self.tick.checked_add(1).unwrap_or_else(|| {
            self.entries.clear();
            self.bytes = 0;
            0
        });
        self.bytes += charge;
        self.entries.insert(
            key,
            CachedCatalogue {
                bytes: Arc::from(bytes.into_boxed_slice()),
                inserted: now,
                touched: self.tick,
            },
        );
    }
}
fn catalogue_cache_key(
    summary: &plurx_core::sharing::ImportSummary,
    user: i64,
    request: &CatalogueRead,
) -> Result<[u8; 32], crate::sharing_client::PeerError> {
    use sha2::{Digest, Sha256};
    struct Writer(Sha256);
    impl std::io::Write for Writer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = Writer(Sha256::new());
    serde_json::to_writer(
        &mut writer,
        &(
            "cinema-receiver-catalogue-cache-v1",
            summary.id,
            summary.source_server_id,
            summary.catalogue_epoch,
            summary.lifecycle_generation,
            summary.assignment_generation,
            summary.endpoint_generation,
            summary.claim_id,
            summary.remote_grant_id,
            user,
            request,
        ),
    )
    .map_err(|_| crate::sharing_client::PeerError::InvalidResponse)?;
    Ok(writer.0.finalize().into())
}
/// The reply-dedup key of one catalogue read: the request's key, whose
/// reply it is when that is a viewer's own Plex account (T4c), and the reply
/// bytes. A viewer's own reads are never another account's; the import's
/// own reads (`playing` None) keep the key they always had.
fn reply_cache_key(request: &[u8; 32], playing: Option<&str>, bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new().chain_update(request);
    if let Some(playing) = playing {
        hasher = hasher
            .chain_update(b"plex-playing-account\0")
            .chain_update(playing.as_bytes());
    }
    hasher.chain_update(Sha256::digest(bytes)).finalize().into()
}
impl SharingManager {
    /// The current active import, the viewer's assignment to the file's
    /// library and a verified pinned connection to its Source. Shared by every
    /// pre-session file read; no offline reply, Local Source ID, B account
    /// identity or session is sent.
    async fn assigned_file_peer(
        &self,
        state: &AppState,
        user: i64,
        reference: &plurx_core::sharing_file_locators::FileLocatorReference,
    ) -> Result<
        (
            plurx_core::sharing::ImportSummary,
            ImportCredential,
            crate::sharing_client::PeerConnection,
        ),
        crate::sharing_client::PeerError,
    > {
        use crate::sharing_client::{PeerConnection, PeerError};
        let import = self.assigned_import(state, user, reference).await?;
        let summary = &import.summary;
        let local = state
            .store
            .sharing_identity(clock_ms())
            .await
            .map_err(|_| PeerError::Unavailable)?;
        let credentials = self.peer_credential(local.server_id, &import)?;
        let expected = plurx_core::sharing::SharingIdentity {
            server_id: summary.source_server_id,
            catalogue_epoch: summary.catalogue_epoch,
            created_at_ms: 0,
        };
        let (peer, _) = PeerConnection::verified(self, &summary.endpoints, &expected).await?;
        self.ensure_current(state, summary).await?;
        Ok((summary.clone(), credentials, peer))
    }

    /// The local half of every pre-session file read: the current active
    /// import the locator names, at its generations, and the viewer's
    /// assignment to the file's library. Cinema reads then verify their
    /// Source; a Plex decision opens the Plex server instead.
    async fn assigned_import(
        &self,
        state: &AppState,
        user: i64,
        reference: &plurx_core::sharing_file_locators::FileLocatorReference,
    ) -> Result<plurx_core::sharing::StoredImport, crate::sharing_client::PeerError> {
        use crate::sharing_client::PeerError;
        if user <= 0 {
            return Err(PeerError::Authentication);
        }
        let import = state
            .store
            .sharing_import(reference.item.import_id)
            .await
            .map_err(|_| PeerError::Unavailable)?
            .ok_or(PeerError::Unavailable)?;
        let summary = &import.summary;
        if summary.state != "active"
            || summary.lifecycle_generation != reference.lifecycle_generation
            || summary.source_server_id != reference.item.server_id
            || summary.catalogue_epoch != reference.item.catalogue_epoch
        {
            return Err(PeerError::Authentication);
        }
        self.ensure_current(state, summary).await?;
        let assigned = state
            .store
            .assigned_catalogue_libraries(
                summary.id,
                user,
                summary.lifecycle_generation,
                summary.assignment_generation,
            )
            .await
            .map_err(|_| PeerError::Unavailable)?;
        if !assigned.contains(&reference.item.library_id) {
            return Err(PeerError::Authentication);
        }
        Ok(import)
    }

    /// The pre-session decision for a Plex file (playback §4 "Decision"):
    /// the same local checks as a Cinema file read, under the catalogue
    /// request budget, then one metadata read of the Plex server. No
    /// transcoder is asked; the Start's own Plex decision is authoritative.
    pub(crate) async fn read_plex_decision(
        &self,
        state: &AppState,
        user: i64,
        reference: &plurx_core::sharing_file_locators::FileLocatorReference,
        request: &crate::plex_source::decision::DecisionInput<'_>,
    ) -> Result<
        (
            plurx_core::sharing::ImportSummary,
            crate::http::sharing_decision_decode::PlexTranscodeFacts,
        ),
        crate::plex_source::decision::Refusal,
    > {
        use crate::plex_source::decision::Refusal;
        use crate::sharing_client::PeerError;
        tokio::time::timeout(Duration::from_secs(15), async {
            let _permit = self
                .catalogue_admission
                .acquire(reference.item.import_id)
                .map_err(Refusal::Peer)?;
            let import = self
                .assigned_import(state, user, reference)
                .await
                .map_err(Refusal::Peer)?;
            let facts =
                crate::plex_source::decision::facts(state, &import, user, reference, request)
                    .await?;
            self.ensure_current(state, &import.summary)
                .await
                .map_err(Refusal::Peer)?;
            Ok((import.summary, facts))
        })
        .await
        .map_err(|_| Refusal::Peer(PeerError::Unavailable))?
    }

    /// Fresh assigned-file preflight through the approved pinned Source only.
    pub async fn read_file_decision(
        &self,
        state: &AppState,
        user: i64,
        reference: &plurx_core::sharing_file_locators::FileLocatorReference,
        request: &crate::http::shared_playback::SourceDecisionRequest,
    ) -> Result<
        (
            plurx_core::sharing::ImportSummary,
            crate::http::shared_playback::SourceDecisionReply,
        ),
        crate::sharing_client::PeerError,
    > {
        use crate::sharing_client::PeerError;
        // The decision's 15 s budget, owned by the wait so a late cut-off
        // after a typed wait still answers "busy", not "unavailable".
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        honour_peer_wait(deadline, || async {
            let _permit = self.catalogue_admission.acquire(reference.item.import_id)?;
            let (summary, credentials, mut peer) =
                self.assigned_file_peer(state, user, reference).await?;
            let reply = peer.file_decision(&credentials.credential, request).await?;
            self.ensure_current(state, &summary).await?;
            Ok::<_, PeerError>((summary, reply))
        })
        .await
    }

    /// A fresh pinned read of one closed pre-session file asset (subtitle
    /// WebVTT, PGS overlay manifest or object, chapter thumbnail). The caller
    /// owns admission; nothing here caches or writes B state.
    pub(crate) async fn read_file_asset(
        &self,
        state: &AppState,
        user: i64,
        reference: &plurx_core::sharing_file_locators::FileLocatorReference,
        target: &crate::http::hls::SourcePlaybackTarget,
        resource: &plurx_core::sharing_resources::SharingFileResource,
        revision: Option<&str>,
    ) -> Result<
        (
            plurx_core::sharing::ImportSummary,
            crate::sharing_client::PeerFileAsset,
        ),
        crate::sharing_client::PeerError,
    > {
        use crate::sharing_client::PeerError;
        tokio::time::timeout(Duration::from_secs(35), async {
            let (summary, credentials, mut peer) =
                self.assigned_file_peer(state, user, reference).await?;
            let asset = peer
                .file_asset(&credentials.credential, target, resource, revision)
                .await?;
            self.ensure_current(state, &summary).await?;
            Ok((summary, asset))
        })
        .await
        .map_err(|_| PeerError::Unavailable)?
    }

    /// Every local authority check an artwork read needs, with no peer call:
    /// the import is active for this lifecycle, names this Source, grant and
    /// catalogue epoch, is current, and the user is assigned the item's
    /// library. A receiver-held snapshot may be served only after this passes.
    pub async fn artwork_authority(
        &self,
        state: &AppState,
        reference: &plurx_core::sharing_artwork::ReceiverArtReference,
    ) -> Result<plurx_core::sharing::StoredImport, crate::sharing_client::PeerError> {
        use crate::sharing_client::PeerError;
        tokio::time::timeout(Duration::from_secs(5), async {
            let import = state
                .store
                .sharing_import(reference.item.import_id)
                .await
                .map_err(|_| PeerError::Unavailable)?
                .ok_or(PeerError::Unavailable)?;
            let summary = &import.summary;
            let source = reference
                .source
                .reference_unverified()
                .map_err(|_| PeerError::InvalidResponse)?;
            if summary.state != "active"
                || summary.lifecycle_generation != reference.lifecycle_generation
                || summary.source_server_id != reference.item.server_id
                || summary.catalogue_epoch != reference.item.catalogue_epoch
                || summary.remote_grant_id != Some(source.grant_id)
            {
                return Err(PeerError::Authentication);
            }
            self.ensure_current(state, summary).await?;
            let assigned = state
                .store
                .assigned_catalogue_libraries(
                    summary.id,
                    reference.user_id,
                    summary.lifecycle_generation,
                    summary.assignment_generation,
                )
                .await
                .map_err(|_| PeerError::Unavailable)?;
            if !assigned.contains(&reference.item.library_id) {
                return Err(PeerError::Authentication);
            }
            Ok(import)
        })
        .await
        .map_err(|_| PeerError::Unavailable)?
    }

    /// The peer dial for an artwork read already authorized by
    /// [`Self::artwork_authority`].
    pub async fn fetch_artwork(
        &self,
        state: &AppState,
        reference: &plurx_core::sharing_artwork::ReceiverArtReference,
        import: &plurx_core::sharing::StoredImport,
    ) -> Result<crate::sharing_client::PeerArtwork, crate::sharing_client::PeerError> {
        use crate::sharing_client::{PeerConnection, PeerError};
        tokio::time::timeout(Duration::from_secs(5), async {
            let summary = &import.summary;
            if summary.kind == plurx_core::sharing::ImportKind::Plex {
                use crate::plex_source::account::CatalogueAccount;
                let reader = crate::plex_source::reader::PlexReader::open(
                    &self.plex, &self.key, state, import,
                )
                .await?;
                // A shared server's art is read with the viewer's own token,
                // as its catalogue is (T4c).
                let user = reference.user_id;
                let reader =
                    match crate::plex_source::account::catalogue(state, reader.record(), user)
                        .await
                        .map_err(PeerError::ViewerAccount)?
                    {
                        CatalogueAccount::Import => reader,
                        CatalogueAccount::Viewer { token, .. } => reader.with_viewer_token(token),
                    };
                let art = reader.artwork(state, &reference.source).await;
                if matches!(
                    art,
                    Err(PeerError::DirectSourceFailed {
                        reason: crate::sharing_client::SourceFailure::CredentialsRejected,
                        credential: crate::sharing_client::SourceCredential::Viewer,
                    })
                ) {
                    state.plex_accounts.evict(user);
                    self.plex.forget_viewer(user);
                }
                let art = art?;
                self.ensure_current(state, summary).await?;
                return Ok(art);
            }
            let local = state
                .store
                .sharing_identity(clock_ms())
                .await
                .map_err(|_| PeerError::Unavailable)?;
            let credentials = self.peer_credential(local.server_id, import)?;
            let expected = plurx_core::sharing::SharingIdentity {
                server_id: summary.source_server_id,
                catalogue_epoch: summary.catalogue_epoch,
                created_at_ms: 0,
            };
            let (mut peer, _) =
                PeerConnection::verified(self, &summary.endpoints, &expected).await?;
            self.ensure_current(state, summary).await?;
            peer.artwork(&credentials.credential, &reference.source)
                .await
        })
        .await
        .map_err(|_| PeerError::Unavailable)?
    }
    /// A bounded live body-authority check, independent of catalogue permits.
    /// It proves no revision, cached bytes, worker or write admission.
    pub async fn current_catalogue_scope(
        &self,
        state: &AppState,
        captured: &plurx_core::store::sharing_catalogue::ReceiverCatalogueScope,
        items: Vec<plurx_core::sharing_catalogue_details::SourceScopeItem>,
        files: Vec<plurx_core::sharing_catalogue_details::SourceScopeFile>,
    ) -> bool {
        let Ok(permit) = self.scope_control.clone().try_acquire_owned() else {
            return false;
        };
        matches!(
            self.scope_proof(state, permit, captured, items, files)
                .await,
            Ok(true)
        )
    }
    /// Waits up to `wait` for scope-control capacity. `None` means the Source
    /// scope checks are saturated, which says nothing about the grant.
    pub(crate) async fn scope_permit_within(
        &self,
        wait: Duration,
    ) -> Option<tokio::sync::OwnedSemaphorePermit> {
        tokio::time::timeout(wait, self.scope_control.clone().acquire_owned())
            .await
            .ok()?
            .ok()
    }
    /// The live Source scope check, with its capacity already held. `Ok(false)`
    /// and `Authentication` are refusals; a missed deadline or unreachable
    /// Source is `Unavailable`. Only a peer that itself answers 429 is `Busy`.
    pub(crate) async fn scope_proof(
        &self,
        state: &AppState,
        _permit: tokio::sync::OwnedSemaphorePermit,
        captured: &plurx_core::store::sharing_catalogue::ReceiverCatalogueScope,
        items: Vec<plurx_core::sharing_catalogue_details::SourceScopeItem>,
        files: Vec<plurx_core::sharing_catalogue_details::SourceScopeFile>,
    ) -> Result<bool, crate::sharing_client::PeerError> {
        use crate::sharing_client::{PeerConnection, PeerError};
        use plurx_core::{sharing::SharingIdentity, sharing_catalogue_details::SourceScopeRequest};
        tokio::time::timeout(Duration::from_secs(1), async {
            let import = state
                .store
                .sharing_import(captured.import_id)
                .await
                .map_err(|_| PeerError::Unavailable)?
                .ok_or(PeerError::Unavailable)?;
            let s = &import.summary;
            if s.state != "active"
                || s.source_server_id != captured.source_server_id
                || s.catalogue_epoch != captured.catalogue_epoch
                || s.lifecycle_generation != captured.lifecycle_generation
                || s.assignment_generation < captured.assignment_generation
                || s.endpoint_generation < captured.endpoint_generation
                || s.claim_id != captured.claim_id
                || s.remote_grant_id != Some(captured.remote_grant_id)
            {
                return Err(PeerError::Authentication);
            }
            if !kind_enabled(state.store.as_ref(), s.kind)
                .await
                .map_err(|_| PeerError::Unavailable)?
            {
                return Err(PeerError::Unavailable);
            }
            if s.kind == plurx_core::sharing::ImportKind::Plex {
                let reader = crate::plex_source::reader::PlexReader::open(
                    &self.plex, &self.key, state, &import,
                )
                .await?;
                let current = reader
                    .scope(state, &captured.libraries, &items, &files)
                    .await?;
                self.ensure_current(state, s).await?;
                return Ok(current);
            }
            let local = state
                .store
                .sharing_identity(clock_ms())
                .await
                .map_err(|_| PeerError::Unavailable)?;
            let credentials = self.peer_credential(local.server_id, &import)?;
            let expected = SharingIdentity {
                server_id: s.source_server_id,
                catalogue_epoch: s.catalogue_epoch,
                created_at_ms: 0,
            };
            let (mut peer, _) = PeerConnection::verified(self, &s.endpoints, &expected).await?;
            if !enabled(state.store.as_ref())
                .await
                .map_err(|_| PeerError::Unavailable)?
            {
                return Err(PeerError::Unavailable);
            }
            let request = SourceScopeRequest {
                server_id: s.source_server_id,
                catalogue_epoch: s.catalogue_epoch,
                grant_id: captured.remote_grant_id,
                recipient_server_id: local.server_id,
                libraries: captured.libraries.clone(),
                items,
                files,
            };
            peer.current_scope(&credentials.credential, &request).await
        })
        .await
        .map_err(|_| PeerError::Unavailable)?
    }
    pub async fn read_admin_libraries(
        &self,
        state: &AppState,
        import_id: uuid::Uuid,
        user: i64,
        hash: &str,
    ) -> Result<
        (
            plurx_core::sharing::ImportSummary,
            Vec<plurx_core::store::sharing_catalogue_source::SourceLibrary>,
        ),
        crate::sharing_client::PeerError,
    > {
        use crate::sharing_client::{PeerConnection, PeerError};
        tokio::time::timeout(Duration::from_secs(8), async {
            let _permit = self.catalogue_admission.acquire(import_id)?;
            let import = tokio::time::timeout(
                Duration::from_secs(1),
                state.store.sharing_import(import_id),
            )
            .await
            .map_err(|_| PeerError::Unavailable)?
            .map_err(|_| PeerError::Unavailable)?
            .ok_or(PeerError::Unavailable)?;
            let summary = &import.summary;
            let scope = plurx_core::store::sharing_catalogue::ReceiverCatalogueScope {
                import_id,
                source_server_id: summary.source_server_id,
                catalogue_epoch: summary.catalogue_epoch,
                lifecycle_generation: summary.lifecycle_generation,
                assignment_generation: summary.assignment_generation,
                endpoint_generation: summary.endpoint_generation,
                claim_id: summary.claim_id,
                remote_grant_id: summary.remote_grant_id.ok_or(PeerError::Unavailable)?,
                libraries: vec![],
            };
            self.ensure_current(state, summary).await?;
            if !state
                .store
                .receiver_admin_catalogue_authorized(hash, user, &scope, clock_ms() / 1000)
                .await
                .map_err(|_| PeerError::Unavailable)?
            {
                return Err(PeerError::Authentication);
            }
            let libraries = if summary.kind == plurx_core::sharing::ImportKind::Plex {
                crate::plex_source::reader::PlexReader::open(&self.plex, &self.key, state, &import)
                    .await?
                    .libraries(state)
                    .await?
            } else {
                let local = state
                    .store
                    .sharing_identity(clock_ms())
                    .await
                    .map_err(|_| PeerError::Unavailable)?;
                let credentials = self.peer_credential(local.server_id, &import)?;
                let expected = plurx_core::sharing::SharingIdentity {
                    server_id: summary.source_server_id,
                    catalogue_epoch: summary.catalogue_epoch,
                    created_at_ms: 0,
                };
                let (mut peer, _) =
                    PeerConnection::verified(self, &summary.endpoints, &expected).await?;
                self.ensure_current(state, summary).await?;
                peer.catalogue_libraries(&credentials.credential)
                    .await?
                    .libraries
            };
            if libraries
                .iter()
                .map(|l| &l.library_id)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != libraries.len()
            {
                return Err(PeerError::InvalidResponse);
            }
            self.ensure_current(state, summary).await?;
            if !state
                .store
                .receiver_admin_catalogue_authorized(hash, user, &scope, clock_ms() / 1000)
                .await
                .map_err(|_| PeerError::Unavailable)?
            {
                return Err(PeerError::Authentication);
            }
            Ok((import.summary, libraries))
        })
        .await
        .map_err(|_| PeerError::Unavailable)?
    }

    pub async fn read_catalogue(
        &self,
        state: &AppState,
        import_id: uuid::Uuid,
        user: i64,
        request: CatalogueRead,
    ) -> Result<
        (plurx_core::sharing::ImportSummary, CatalogueReply),
        crate::sharing_client::PeerError,
    > {
        let (summary, reply, _) = self
            .read_catalogue_within(CATALOGUE_DEADLINE, state, import_id, user, request, false)
            .await?;
        Ok((summary, reply))
    }
    /// [`Self::read_catalogue`] for a batch or an item, plus the series title
    /// of each episode in it. The titles have their own time on top of the
    /// read's, so looking for them never costs the reply its deadline.
    pub async fn read_catalogue_with_series(
        &self,
        state: &AppState,
        import_id: uuid::Uuid,
        user: i64,
        request: CatalogueRead,
    ) -> Result<
        (
            plurx_core::sharing::ImportSummary,
            CatalogueReply,
            series_titles::SeriesTitles,
        ),
        crate::sharing_client::PeerError,
    > {
        let deadline = CATALOGUE_DEADLINE + series_titles::SERIES_TITLE_BUDGET;
        self.read_catalogue_within(deadline, state, import_id, user, request, true)
            .await
    }
    async fn read_catalogue_within(
        &self,
        deadline: Duration,
        state: &AppState,
        import_id: uuid::Uuid,
        user: i64,
        request: CatalogueRead,
        series: bool,
    ) -> Result<
        (
            plurx_core::sharing::ImportSummary,
            CatalogueReply,
            series_titles::SeriesTitles,
        ),
        crate::sharing_client::PeerError,
    > {
        tokio::time::timeout(
            deadline,
            self.read_catalogue_inner(state, import_id, user, request, series),
        )
        .await
        .map_err(|_| {
            tracing::warn!(phase = "catalogue_deadline", %import_id, "shared catalogue read timed out");
            crate::sharing_client::PeerError::Unavailable
        })?
    }
    /// A catalogue read answered by a Plex import's server (Plex plan §3.2),
    /// with the token [`crate::plex_source::account::catalogue`] chooses for
    /// `user`: the import's own, or on a shared server the viewer's own
    /// (T4c), so Plex's share filters decide what they see. Also answers
    /// whose reply it is: a viewer's own reads are never deduplicated with
    /// another account's (`None` for the import's token, whose key is
    /// unchanged).
    async fn read_plex_catalogue(
        &self,
        state: &AppState,
        import: &plurx_core::sharing::StoredImport,
        user: i64,
        request: &CatalogueRead,
    ) -> Result<
        (CatalogueReply, series_titles::SeriesTitles, Option<String>),
        crate::sharing_client::PeerError,
    > {
        use crate::plex_source::account::{CatalogueAccount, ViewerAccountRefusal};
        use crate::sharing_client::{PeerError, SourceCredential, SourceFailure};
        let mut refetched = false;
        loop {
            let reader =
                crate::plex_source::reader::PlexReader::open(&self.plex, &self.key, state, import)
                    .await?;
            let (reader, playing, fresh) =
                match crate::plex_source::account::catalogue(state, reader.record(), user)
                    .await
                    .map_err(PeerError::ViewerAccount)?
                {
                    CatalogueAccount::Import => (reader, None, false),
                    CatalogueAccount::Viewer {
                        account_uuid,
                        token,
                        fresh,
                    } => (
                        reader.with_viewer_token(token),
                        Some(format!("viewer:{user}:{account_uuid}")),
                        fresh,
                    ),
                };
            self.ensure_current(state, &import.summary).await?;
            match Self::plex_reply(state, &reader, request).await {
                // The server rejected the viewer's own token: forget it, and
                // ask plex.tv once more if it was reused; a fresh one
                // rejected is final, and never reported as a dead import.
                Err(PeerError::DirectSourceFailed {
                    reason: SourceFailure::CredentialsRejected,
                    credential: SourceCredential::Viewer,
                }) => {
                    state.plex_accounts.evict(user);
                    self.plex.forget_viewer(user);
                    if fresh || refetched {
                        return Err(PeerError::ViewerAccount(
                            ViewerAccountRefusal::TokenRejected,
                        ));
                    }
                    refetched = true;
                }
                answer => return answer.map(|(reply, titles)| (reply, titles, playing)),
            }
        }
    }
    async fn plex_reply(
        state: &AppState,
        reader: &crate::plex_source::reader::PlexReader<'_>,
        request: &CatalogueRead,
    ) -> Result<(CatalogueReply, series_titles::SeriesTitles), crate::sharing_client::PeerError>
    {
        Ok(match request {
            CatalogueRead::Libraries => (
                CatalogueReply::Libraries(reader.libraries(state).await?),
                series_titles::SeriesTitles::new(),
            ),
            CatalogueRead::Page {
                library,
                parent,
                q,
                cursor,
                limit,
                sort,
            } => {
                let (page, titles) = reader
                    .page(
                        state,
                        crate::plex_source::reader::PageRequest {
                            library,
                            parent: parent.as_ref(),
                            q,
                            cursor: cursor.as_deref(),
                            limit: *limit,
                            sort: *sort,
                        },
                    )
                    .await?;
                (CatalogueReply::Page(page), titles)
            }
            CatalogueRead::Item(item) => {
                let (details, titles) = reader.item(state, item).await?;
                (CatalogueReply::Item(details), titles)
            }
            CatalogueRead::Batch(batch) => {
                let (batch, titles) = reader.batch(state, batch).await?;
                (CatalogueReply::Batch(batch), titles)
            }
        })
    }
    async fn read_catalogue_inner(
        &self,
        state: &AppState,
        import_id: uuid::Uuid,
        user: i64,
        request: CatalogueRead,
        series: bool,
    ) -> Result<
        (
            plurx_core::sharing::ImportSummary,
            CatalogueReply,
            series_titles::SeriesTitles,
        ),
        crate::sharing_client::PeerError,
    > {
        use crate::sharing_client::{PeerConnection, PeerError};
        use plurx_core::sharing::SharingIdentity;
        if user <= 0 {
            return Err(PeerError::Authentication);
        }
        let _permit = self.catalogue_admission.turn(import_id).await?;
        let import = tokio::time::timeout(
            Duration::from_secs(1),
            state.store.sharing_import(import_id),
        )
        .await
        .map_err(|_| PeerError::Unavailable)?
        .map_err(|_| PeerError::Unavailable)?
        .ok_or(PeerError::Unavailable)?;
        if import.summary.state != "active" {
            return Err(PeerError::Unavailable);
        }
        self.ensure_current(state, &import.summary).await?;
        let assigned = state
            .store
            .assigned_catalogue_libraries(
                import_id,
                user,
                import.summary.lifecycle_generation,
                import.summary.assignment_generation,
            )
            .await
            .map_err(|_| PeerError::Unavailable)?;
        if assigned.is_empty() {
            return Err(PeerError::Authentication);
        }
        if let CatalogueRead::Page { library, .. } = &request {
            if !assigned.contains(library) {
                return Err(PeerError::Authentication);
            }
        }
        match &request {
            CatalogueRead::Page {
                q, cursor, limit, ..
            } if q.len() > 512
                || q.chars().any(char::is_control)
                || cursor.as_ref().is_some_and(|c| c.len() > 4096)
                || !(1..=200).contains(limit) =>
            {
                return Err(PeerError::InvalidResponse);
            }
            CatalogueRead::Batch(batch) => {
                batch.validate().map_err(|_| PeerError::InvalidResponse)?
            }
            _ => {}
        }
        let cache_key = catalogue_cache_key(&import.summary, user, &request)?;
        // Whose reply this is when it is not the import's own (T4c).
        let mut playing = None;
        let mut titles = series_titles::SeriesTitles::new();
        let mut reply = if import.summary.kind == plurx_core::sharing::ImportKind::Plex {
            // Plex names an episode's series on the episode, so the titles come
            // with the reply: same read, same account, no further request.
            let (reply, named, account) = self
                .read_plex_catalogue(state, &import, user, &request)
                .await
                .inspect_err(crate::plex_source::metrics::browse_refused)?;
            playing = account;
            if series {
                titles = named;
            }
            reply
        } else {
            let local = state
                .store
                .sharing_identity(clock_ms())
                .await
                .map_err(|_| PeerError::Unavailable)?;
            let credentials = self.peer_credential(local.server_id, &import)?;
            let expected = SharingIdentity {
                server_id: import.summary.source_server_id,
                catalogue_epoch: import.summary.catalogue_epoch,
                created_at_ms: 0,
            };
            let verify_started = std::time::Instant::now();
            let (mut peer, identity) =
                PeerConnection::verified(self, &import.summary.endpoints, &expected)
                    .await
                    .inspect_err(|error| {
                        tracing::warn!(phase = "catalogue_verify", %import_id, ?error,
                    elapsed_ms = verify_started.elapsed().as_millis() as u64,
                    "shared catalogue peer verification failed");
                    })?;
            self.ensure_current(state, &import.summary).await?;
            let request_started = std::time::Instant::now();
            let reply = async {
                Ok::<_, PeerError>(match request {
                    CatalogueRead::Libraries => CatalogueReply::Libraries(
                        peer.catalogue_libraries(&credentials.credential)
                            .await?
                            .libraries,
                    ),
                    CatalogueRead::Page {
                        library,
                        parent,
                        q,
                        cursor,
                        limit,
                        sort,
                    } => CatalogueReply::Page(
                        peer.catalogue_page(
                            &credentials.credential,
                            &library,
                            parent.as_ref(),
                            crate::sharing_client::PageQuery {
                                q: &q,
                                cursor: cursor.as_deref(),
                                limit,
                                browse: (parent.is_none()
                                    && identity
                                        .supports(crate::sharing_client::CATALOGUE_BROWSE_FEATURE))
                                .then_some(sort),
                            },
                        )
                        .await?,
                    ),
                    CatalogueRead::Item(item) => CatalogueReply::Item(
                        peer.catalogue_item(&credentials.credential, &item).await?,
                    ),
                    CatalogueRead::Batch(batch) => CatalogueReply::Batch(
                        peer.catalogue_batch(&credentials.credential, &batch)
                            .await?,
                    ),
                })
            }
            .await
            .inspect_err(|error| {
                tracing::warn!(phase = "catalogue_request", %import_id, ?error,
                elapsed_ms = request_started.elapsed().as_millis() as u64,
                "shared catalogue request failed");
            })?;
            // Read before the authority checks below, so they cover the titles too.
            if series {
                titles = series_titles::series_titles(
                    &mut series_titles::PeerParents {
                        peer: &mut peer,
                        credential: &credentials.credential,
                    },
                    &reply.items(),
                    &assigned,
                )
                .await;
            }
            reply
        };
        let current = state
            .store
            .sharing_import(import_id)
            .await
            .map_err(|_| PeerError::Unavailable)?
            .ok_or(PeerError::Unavailable)?;
        if current.summary.assignment_generation != import.summary.assignment_generation
            || current.summary.lifecycle_generation != import.summary.lifecycle_generation
            || current.summary.endpoint_generation != import.summary.endpoint_generation
            || current.summary.source_server_id != import.summary.source_server_id
            || current.summary.catalogue_epoch != import.summary.catalogue_epoch
            || current.summary.remote_grant_id != import.summary.remote_grant_id
            || current.summary.state != "active"
        {
            return Err(PeerError::Unavailable);
        }
        self.ensure_current(state, &import.summary).await?;
        let assigned = tokio::time::timeout(
            Duration::from_secs(1),
            state.store.assigned_catalogue_libraries(
                import_id,
                user,
                import.summary.lifecycle_generation,
                import.summary.assignment_generation,
            ),
        )
        .await
        .map_err(|_| PeerError::Unavailable)?
        .map_err(|_| PeerError::Unavailable)?;
        if assigned.is_empty() {
            return Err(PeerError::Authentication);
        }
        match &mut reply {
            CatalogueReply::Item(details) => {
                if !assigned.contains(&details.item.library_id) {
                    return Err(PeerError::Authentication);
                }
            }
            CatalogueReply::Libraries(libraries) => {
                libraries.retain(|library| assigned.contains(&library.library_id))
            }
            CatalogueReply::Page(page) => {
                if page
                    .items
                    .iter()
                    .any(|item| !assigned.contains(&item.library_id))
                {
                    return Err(PeerError::Authentication);
                }
            }
            CatalogueReply::Batch(batch) => {
                for entry in &mut batch.items {
                    if entry
                        .item
                        .as_ref()
                        .is_some_and(|item| !assigned.contains(&item.library_id))
                    {
                        entry.item = None;
                    }
                }
            }
        }
        for item in reply.items() {
            for art in &item.art {
                let resource = art
                    .resource
                    .reference_unverified()
                    .map_err(|_| PeerError::InvalidResponse)?;
                if resource.server_id != import.summary.source_server_id
                    || resource.catalogue_epoch != import.summary.catalogue_epoch
                    || Some(resource.grant_id) != import.summary.remote_grant_id
                    || resource.expires_at_ms <= clock_ms()
                    || resource.expires_at_ms
                        > clock_ms()
                            .saturating_add(plurx_core::sharing_artwork::ART_RESOURCE_LIFETIME_MS)
                {
                    return Err(PeerError::InvalidResponse);
                }
            }
        }
        // Until the Source exposes a smaller current-digest proof, every hit
        // still takes the full fresh pinned read above. Changed or unauthorized
        // data can therefore never be served from this cache.
        let bytes = serde_json::to_vec(&reply).map_err(|_| PeerError::InvalidResponse)?;
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(PeerError::InvalidResponse);
        }
        // Closed response bytes include the received revisions and observed
        // scope/catalogue counters. A different current witness gets a distinct
        // entry, even when the request and receiver generations are unchanged.
        let cache_key = reply_cache_key(&cache_key, playing.as_deref(), &bytes);
        let now = std::time::Instant::now();
        let mut cache = self.catalogue_cache.lock().expect("catalogue cache");
        if let Some(previous) = cache.fresh(&cache_key, now) {
            if previous.as_ref() == bytes.as_slice() {
                reply =
                    serde_json::from_slice(&previous).map_err(|_| PeerError::InvalidResponse)?;
            } else {
                cache.remember(cache_key, bytes, now);
            }
        } else {
            cache.remember(cache_key, bytes, now);
        }
        Ok((import.summary, reply, titles))
    }
}

#[cfg(test)]
mod catalogue_admission_tests {
    use super::*;
    /// T4c: a viewer's own Plex reads are keyed by the account that read
    /// them, so identical bytes read by two accounts are two entries; the
    /// import's own reads keep the key they had before viewer reads existed.
    #[test]
    fn reply_dedup_is_keyed_by_the_playing_account_and_import_reads_keep_their_key() {
        use sha2::{Digest, Sha256};
        let request = [7_u8; 32];
        let bytes = br#"{"items":[]}"#;
        let before: [u8; 32] = Sha256::new()
            .chain_update(request)
            .chain_update(Sha256::digest(bytes))
            .finalize()
            .into();
        assert_eq!(reply_cache_key(&request, None, bytes), before);
        let a = reply_cache_key(&request, Some("viewer:2:acct-a"), bytes);
        let b = reply_cache_key(&request, Some("viewer:2:acct-b"), bytes);
        assert_ne!(a, b);
        assert_ne!(a, before);
        assert_eq!(a, reply_cache_key(&request, Some("viewer:2:acct-a"), bytes));
    }
    #[test]
    fn sharing_catalogue_admission_is_bounded_and_releases_on_cancellation() {
        let admission = Arc::new(CatalogueAdmission::default());
        let ids: Vec<_> = (0..5).map(|_| uuid::Uuid::new_v4()).collect();
        let mut permits: Vec<_> = ids[..4]
            .iter()
            .map(|id| admission.acquire(*id).expect("synthetic catalogue fixture"))
            .collect();
        assert!(admission.acquire(ids[0]).is_err());
        assert!(admission.acquire(ids[4]).is_err());
        drop(permits.pop());
        let replacement = admission
            .acquire(ids[4])
            .expect("synthetic catalogue fixture");
        drop(replacement);
        drop(permits);
        assert_eq!(admission.global.available_permits(), 4);
        assert!(admission
            .imports
            .lock()
            .expect("synthetic catalogue fixture")
            .is_empty());
        drop(
            admission
                .acquire(ids[0])
                .expect("synthetic catalogue fixture"),
        );
    }
}

#[cfg(test)]
mod peer_wait_tests {
    use super::*;
    use crate::sharing_client::PeerError;

    /// Regression (M4 Air, 2026-11-23 16:06:36Z, 'Avatar'): a shared decision
    /// read met a typed busy answer and the viewer was told the host "could
    /// not determine how to play this file". A wait that fits the read's
    /// budget is waited out and the same read asked again.
    #[tokio::test(start_paused = true)]
    async fn a_typed_wait_inside_the_budget_is_waited_out_and_asked_again() {
        let attempts = std::sync::atomic::AtomicUsize::new(0);
        let start = tokio::time::Instant::now();
        let answer = honour_peer_wait(start + Duration::from_secs(15), || async {
            match attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 | 1 => Err(PeerError::Busy {
                    retry_after_secs: 2,
                }),
                _ => Ok("decision"),
            }
        })
        .await;
        assert!(matches!(answer, Ok("decision")), "{answer:?}");
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 3);
        // The Source's 2 s, then doubled, each with under half a second of
        // jitter: 6 s and less than 7 s in all.
        let elapsed = start.elapsed();
        assert!(
            elapsed >= Duration::from_secs(6) && elapsed < Duration::from_secs(7),
            "{elapsed:?}"
        );
    }

    /// Review follow-up: a host that stays busy is asked three times at most,
    /// never every second until the deadline.
    #[tokio::test(start_paused = true)]
    async fn a_host_that_stays_busy_is_asked_three_times_at_most() {
        let attempts = std::sync::atomic::AtomicUsize::new(0);
        let start = tokio::time::Instant::now();
        let answer = honour_peer_wait(start + Duration::from_secs(60), || async {
            attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err::<(), _>(PeerError::Busy {
                retry_after_secs: 1,
            })
        })
        .await;
        assert!(matches!(
            answer,
            Err(PeerError::Busy {
                retry_after_secs: 1
            })
        ));
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    /// Review follow-up: the decision read is the one that waits. Removing the
    /// wait from it must fail a test, not leave every test green.
    #[test]
    fn the_shared_decision_read_waits_out_a_busy_host() {
        let source = include_str!("sharing.rs");
        let start = source
            .find("pub async fn read_file_decision(")
            .expect("decision read");
        let body = &source[start..];
        let body = &body[..body.find("\n    }\n").expect("decision read end")];
        let wait = body
            .find("honour_peer_wait(deadline,")
            .expect("the decision read waits");
        let admission = body
            .find("self.catalogue_admission.acquire(")
            .expect("admission is taken");
        let decision = body.find(".file_decision(").expect("the Source is asked");
        assert!(
            wait < admission && admission < decision,
            "each attempt takes its own admission and asks the Source inside the wait"
        );
        assert!(
            !body.contains("tokio::time::timeout("),
            "the wait owns the deadline"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_wait_past_the_budget_and_every_refusal_come_back_as_they_came() {
        let start = tokio::time::Instant::now();
        let busy = honour_peer_wait(start + Duration::from_secs(3), || async {
            Err::<(), _>(PeerError::Busy {
                retry_after_secs: 5,
            })
        })
        .await;
        assert!(matches!(
            busy,
            Err(PeerError::Busy {
                retry_after_secs: 5
            })
        ));
        assert_eq!(
            start.elapsed(),
            Duration::ZERO,
            "a wait that cannot fit is not slept"
        );
        let attempts = std::sync::atomic::AtomicUsize::new(0);
        let refused = honour_peer_wait(start + Duration::from_secs(15), || async {
            attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err::<(), _>(PeerError::Rejected(axum::http::StatusCode::NOT_FOUND))
        })
        .await;
        assert!(matches!(
            refused,
            Err(PeerError::Rejected(axum::http::StatusCode::NOT_FOUND))
        ));
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// Review follow-up: a read the deadline cuts off after a typed wait is
    /// that wait, so the viewer is still told "retry shortly".
    #[tokio::test(start_paused = true)]
    async fn a_read_cut_off_after_a_wait_reports_the_wait_not_a_timeout() {
        let attempts = std::sync::atomic::AtomicUsize::new(0);
        let start = tokio::time::Instant::now();
        let answer = honour_peer_wait(start + Duration::from_secs(15), || async {
            match attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 => {
                    tokio::time::sleep(Duration::from_secs(12)).await;
                    Err::<(), _>(PeerError::Busy {
                        retry_after_secs: 1,
                    })
                }
                _ => {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    Ok(())
                }
            }
        })
        .await;
        assert!(
            matches!(
                answer,
                Err(PeerError::Busy {
                    retry_after_secs: 1
                })
            ),
            "{answer:?}"
        );
        assert_eq!(start.elapsed(), Duration::from_secs(15));
        let never = honour_peer_wait(start + Duration::from_secs(20), || async {
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok::<(), PeerError>(())
        })
        .await;
        assert!(
            matches!(never, Err(PeerError::Unavailable)),
            "a plain timeout stays one"
        );
    }

    /// The receiver's own one-read-per-import admission is a typed wait too.
    #[test]
    fn a_busy_catalogue_admission_is_a_typed_wait() {
        let admission = Arc::new(CatalogueAdmission::default());
        let import = uuid::Uuid::new_v4();
        let _held = admission.acquire(import).expect("first read");
        assert!(matches!(
            admission.acquire(import),
            Err(PeerError::Busy {
                retry_after_secs: 1
            })
        ));
    }
}

#[cfg(test)]
mod catalogue_cancellation_tests {
    use super::*;
    #[tokio::test]
    async fn sharing_catalogue_aborted_operation_releases_import_and_global_admission() {
        let admission = Arc::new(CatalogueAdmission::default());
        let import = uuid::Uuid::new_v4();
        let task_admission = admission.clone();
        let (ready, waiting) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let _permit = task_admission.acquire(import).expect("synthetic admission");
            ready.send(()).expect("fixture receiver");
            std::future::pending::<()>().await;
        });
        waiting.await.expect("fixture admission");
        assert!(admission.acquire(import).is_err());
        task.abort();
        assert!(task.await.expect_err("cancelled fixture").is_cancelled());
        assert_eq!(admission.global.available_permits(), 4);
        drop(admission.acquire(import).expect("released import"));
    }

    /// Play reads a title while the page's own lists are still being read. The
    /// second read was refused at once and the viewer was told the server was
    /// offline or busy.
    #[tokio::test]
    async fn sharing_catalogue_second_read_takes_its_turn_when_the_first_ends() {
        let admission = Arc::new(CatalogueAdmission::default());
        let import = uuid::Uuid::new_v4();
        let first = admission.acquire(import).expect("first read");
        let mut second = Box::pin(admission.turn(import));
        tokio::select! {
            biased;
            _ = second.as_mut() => panic!("the first read still has the turn"),
            () = std::future::ready(()) => {}
        }
        drop(first);
        let second = second.await.expect("its turn");
        assert!(admission.acquire(import).is_err(), "still one at a time");
        drop(second);
        assert_eq!(admission.global.available_permits(), 4);
        assert_eq!(admission.waiters.available_permits(), CATALOGUE_WAITERS);
    }

    #[tokio::test(start_paused = true)]
    async fn sharing_catalogue_turn_is_bounded_in_time_and_number() {
        let admission = Arc::new(CatalogueAdmission::default());
        let import = uuid::Uuid::new_v4();
        let _first = admission.acquire(import).expect("a read that hangs");
        let started = tokio::time::Instant::now();
        assert!(matches!(
            admission.turn(import).await,
            Err(crate::sharing_client::PeerError::Busy { .. })
        ));
        assert_eq!(started.elapsed(), CATALOGUE_TURN);
        let _full = admission
            .waiters
            .try_acquire_many(CATALOGUE_WAITERS as u32)
            .expect("every place");
        let started = tokio::time::Instant::now();
        assert!(admission.turn(import).await.is_err());
        assert_eq!(started.elapsed(), Duration::ZERO, "no place, no wait");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plurx_core::{
        secrets::{CredentialKey, SharingSecretPurpose},
        sharing::{ImportSummary, StoredImport},
    };
    #[test]
    fn sharing_boot_activation_observation_is_tri_state_and_survives_enable_wakes() {
        let manager = SharingManager::new(
            Arc::new(CredentialKey::from_bytes([41; 32])),
            PathBuf::from("unused-advisory-fixture"),
            SharingNetworkConfig::default(),
        );
        assert_eq!(manager.status().source_activation_at_boot, None);
        manager.observe_source_activation_at_boot(Some(false));
        manager.enablement_written(true);
        assert_eq!(manager.status().source_activation_at_boot, Some(false));
        manager.observe_source_activation_at_boot(Some(true));
        manager.enablement_written(false);
        assert_eq!(manager.status().source_activation_at_boot, Some(true));
        assert_eq!(manager.status().listener, "not_started");
    }
    #[test]
    fn sharing_current_activation_refresh_preserves_historical_boot_observation() {
        let manager = SharingManager::new(
            Arc::new(CredentialKey::from_bytes([42; 32])),
            PathBuf::from("unused-current-advisory-fixture"),
            SharingNetworkConfig::default(),
        );
        manager.observe_source_activation_at_boot(Some(false));
        manager.observe_source_activation_current(Some(true));
        assert_eq!(manager.status().source_activation_at_boot, Some(false));
        assert_eq!(manager.status().source_activation_current, Some(true));
        manager.enablement_written(false);
        manager.observe_source_activation_current(None);
        assert_eq!(manager.status().source_activation_at_boot, Some(false));
        assert_eq!(manager.status().source_activation_current, None);
    }
    #[test]
    fn sharing_source_dispatch_retains_complete_receiver_recipe_and_private_request() {
        use plurx_core::{
            sharing::SourceId,
            sharing_catalogue::SharedReference,
            sharing_catalogue_details::FileRevision,
            sharing_receiver_sessions::{
                ReceiverProducerKind, ReceiverSessionIntent, RemoteSourceRecipe,
            },
            store::sharing_catalogue::ReceiverCatalogueScope,
        };
        let reference = SharedReference {
            import_id: uuid::Uuid::new_v4(),
            server_id: uuid::Uuid::new_v4(),
            catalogue_epoch: uuid::Uuid::new_v4(),
            library_id: SourceId::parse("0").expect("receiver request fixture"),
            item_id: SourceId::parse("9007199254740993").expect("receiver request fixture"),
        };
        let original = serde_json::json!({"playback_id":"player", "request_id":"client-attempt",
            "start":30.5,"caps":{"v":2,"nested":{"codec":"original"}},"audio":2});
        let intent = ReceiverSessionIntent {
            scope: ReceiverCatalogueScope {
                import_id: reference.import_id,
                source_server_id: reference.server_id,
                catalogue_epoch: reference.catalogue_epoch,
                lifecycle_generation: 3,
                assignment_generation: 4,
                endpoint_generation: 5,
                claim_id: uuid::Uuid::new_v4(),
                remote_grant_id: uuid::Uuid::new_v4(),
                libraries: vec![reference.library_id.clone()],
            },
            user_id: 1,
            login_hash: "a".repeat(64),
            source_position_ms: 0,
            recipe: RemoteSourceRecipe {
                kind: ReceiverProducerKind::RemoteSource,
                version: 1,
                reference,
                lifecycle_generation: 3,
                file_id: SourceId::parse("0").expect("receiver request fixture"),
                file_revision: FileRevision::parse(&"b".repeat(64))
                    .expect("receiver request fixture"),
                source_request_id: uuid::Uuid::new_v4(),
                parent_login_hash: "a".repeat(64),
                request_json: serde_json::to_string(&original).expect("receiver request fixture"),
            },
        };
        let recipe = &intent.recipe;
        let target = crate::http::hls::SourcePlaybackTarget {
            server_id: recipe.reference.server_id,
            catalogue_epoch: recipe.reference.catalogue_epoch,
            library_id: recipe.reference.library_id.clone(),
            item_id: recipe.reference.item_id.clone(),
            file_id: recipe.file_id.clone(),
            revision: recipe.file_revision.clone(),
        };
        let mut private = original.clone();
        private["request_id"] = recipe.source_request_id.to_string().into();
        private["playback_id"] = receiver_playback_id(recipe).into();
        let mut wrapper = serde_json::json!({"reference":target,"session":private});
        let encode = |value: &serde_json::Value| {
            serde_json::to_string(value).expect("receiver request fixture")
        };
        assert!(receiver_source_request(&intent, &encode(&wrapper)).is_ok());
        assert_eq!(recipe.request_json, encode(&original));
        for field in ["start", "audio", "caps"] {
            let saved = wrapper["session"][field].clone();
            wrapper["session"][field] = serde_json::Value::Null;
            assert!(
                receiver_source_request(&intent, &encode(&wrapper)).is_err(),
                "{field}"
            );
            wrapper["session"][field] = saved;
        }
        // The viewer's own playback id never reaches the Source.
        wrapper["session"]["playback_id"] = original["playback_id"].clone();
        assert!(receiver_source_request(&intent, &encode(&wrapper)).is_err());
        wrapper["session"]["playback_id"] = receiver_playback_id(recipe).into();
        wrapper["session"]["request_id"] = uuid::Uuid::new_v4().to_string().into();
        assert!(receiver_source_request(&intent, &encode(&wrapper)).is_err());
        let mut different_login = intent.clone();
        different_login.login_hash = "c".repeat(64);
        wrapper["session"]["request_id"] = recipe.source_request_id.to_string().into();
        assert!(receiver_source_request(&different_login, &encode(&wrapper)).is_err());
    }
    #[test]
    fn sharing_import_ciphertext_preserves_pairing_metadata_without_the_bootstrap_secret() {
        let key = Arc::new(CredentialKey::from_bytes([41; 32]));
        let local = uuid::Uuid::new_v4();
        let import_id = uuid::Uuid::new_v4();
        let invitation = uuid::Uuid::new_v4();
        let grant = plurx_core::sharing::new_secret().expect("synthetic grant");
        let clear = ImportCredential::encode(
            &grant,
            invitation,
            1000,
            "Original recipient name",
            2000,
            Some(1800),
        )
        .expect("payload");
        let credential = key
            .seal_sharing(
                SharingSecretPurpose::Credential,
                local,
                import_id,
                clear.expose(),
            )
            .expect("sealed credential");
        assert!(!credential
            .to_persist()
            .expect("ciphertext")
            .contains(grant.expose()));
        assert!(!credential
            .to_persist()
            .expect("ciphertext")
            .contains("Original recipient name"));
        let mut stored = StoredImport {
            summary: ImportSummary {
                id: import_id,
                source_server_id: uuid::Uuid::new_v4(),
                catalogue_epoch: uuid::Uuid::new_v4(),
                source_name: "Source".into(),
                claim_id: uuid::Uuid::new_v4(),
                remote_grant_id: Some(uuid::Uuid::new_v4()),
                state: "pending".into(),
                assignment_generation: 1,
                lifecycle_generation: 1,
                endpoint_generation: 1,
                observed_endpoint_revision: None,
                endpoints: vec![],
                kind: plurx_core::sharing::ImportKind::Cinema,
            },
            credential,
            claim: None,
        };
        let manager = SharingManager::new(
            key,
            "unused fixture directory".into(),
            SharingNetworkConfig::default(),
        );
        let recovered = ImportCredential::open(&manager, local, &stored).expect("restart recovery");
        assert_eq!(recovered.credential.expose(), grant.expose());
        assert_eq!(recovered.invitation_id, invitation);
        assert_eq!(recovered.started_at_ms, 1000);
        assert_eq!(recovered.claim_deadline_ms, 2000);
        assert_eq!(recovered.pending_expires_at_ms, Some(1800));
        assert_eq!(recovered.recipient_name, "Original recipient name");
        assert!(ImportCredential::open(&manager, uuid::Uuid::new_v4(), &stored).is_err());
        stored.summary.id = uuid::Uuid::new_v4();
        assert!(ImportCredential::open(&manager, local, &stored).is_err());
    }
    #[test]
    fn plex_imports_never_open_a_cinema_peer_credential() {
        let key = Arc::new(CredentialKey::from_bytes([43; 32]));
        let local = uuid::Uuid::new_v4();
        let import_id = uuid::Uuid::new_v4();
        let grant = plurx_core::sharing::new_secret().expect("synthetic grant");
        let clear =
            ImportCredential::encode(&grant, uuid::Uuid::new_v4(), 1000, "Viewer", 2000, None)
                .expect("payload");
        let credential = key
            .seal_sharing(
                SharingSecretPurpose::Credential,
                local,
                import_id,
                clear.expose(),
            )
            .expect("sealed credential");
        let mut stored = StoredImport {
            summary: ImportSummary {
                id: import_id,
                source_server_id: uuid::Uuid::new_v4(),
                catalogue_epoch: uuid::Uuid::new_v4(),
                source_name: "Source".into(),
                claim_id: uuid::Uuid::new_v4(),
                remote_grant_id: Some(uuid::Uuid::new_v4()),
                state: "active".into(),
                assignment_generation: 1,
                lifecycle_generation: 1,
                endpoint_generation: 1,
                observed_endpoint_revision: None,
                endpoints: vec![],
                kind: plurx_core::sharing::ImportKind::Cinema,
            },
            credential,
            claim: None,
        };
        let manager = SharingManager::new(
            key,
            "unused fixture directory".into(),
            SharingNetworkConfig::default(),
        );
        assert!(manager.peer_credential(local, &stored).is_ok());
        // The same sealed bytes under a Plex import: refused before opening,
        // and every Cinema dispatch answers a typed protocol refusal.
        stored.summary.kind = plurx_core::sharing::ImportKind::Plex;
        assert!(ImportCredential::open(&manager, local, &stored).is_err());
        assert!(matches!(
            manager.peer_credential(local, &stored),
            Err(crate::sharing_client::PeerError::ProtocolUnsupported)
        ));
    }

    #[tokio::test]
    async fn a_disabled_plex_import_owes_no_grant_end() {
        let state = crate::http::test_app_state();
        let import_id = crate::http::plex_import_test_fixture(&state, 1).await;
        let mut stored = state
            .store
            .sharing_import(import_id)
            .await
            .expect("read")
            .expect("present");
        stored.summary.state = "disabled".into();
        assert!(stored.summary.remote_grant_id.is_some());
        // Delivered at once, with no peer contacted and no credential opened.
        assert!(matches!(
            state.sharing.deliver_import_end(&state, stored).await,
            Ok(true)
        ));
    }
}

#[cfg(test)]
mod catalogue_cache_tests {
    use super::*;
    fn key(n: u64) -> [u8; 32] {
        let mut key = [0; 32];
        key[..8].copy_from_slice(&n.to_be_bytes());
        key
    }
    #[test]
    fn sharing_catalogue_cache_enforces_ram_lru_entry_and_absolute_ttl_bounds() {
        let now = std::time::Instant::now();
        let mut cache = CatalogueCache::default();
        for n in 0..8 {
            cache.remember(key(n), vec![n as u8; 4 * 1024 * 1024], now);
        }
        assert!(cache.bytes <= CATALOGUE_CACHE_BYTES);
        assert!(cache.fresh(&key(0), now).is_none());
        assert!(cache.fresh(&key(1), now).is_some());
        cache.remember(key(8), vec![8; 4 * 1024 * 1024], now);
        assert!(cache.fresh(&key(2), now).is_none());
        assert!(cache.fresh(&key(1), now).is_some());
        // Touching never extends the insertion TTL.
        assert!(cache
            .fresh(&key(1), now + Duration::from_secs(29))
            .is_some());
        assert!(cache
            .fresh(&key(1), now + Duration::from_secs(30))
            .is_none());
        cache.remember(key(9), vec![0; 4 * 1024 * 1024 + 1], now);
        assert!(!cache.entries.contains_key(&key(9)));
        cache = CatalogueCache::default();
        for n in 0..2049 {
            cache.remember(key(n), vec![1], now);
        }
        assert_eq!(cache.entries.len(), 2048);
        assert!(!cache.entries.contains_key(&key(0)));
        assert_eq!(cache.bytes, 2048 * 257);
        cache.remember(key(2048), vec![2, 3], now);
        assert_eq!(
            cache.fresh(&key(2048), now).expect("replacement").as_ref(),
            &[2, 3]
        );
        cache.tick = u64::MAX;
        assert!(cache.fresh(&key(2048), now).is_none());
        assert!(cache.entries.is_empty());
        assert_eq!(cache.bytes, 0);
    }
    #[test]
    fn an_updated_cinema_takes_the_addresses_it_was_not_sent_before() {
        use super::{Adoption, PeerEndpointManifest};
        let endpoint = |last: u8| plurx_core::sharing::Endpoint {
            ipv4: std::net::Ipv4Addr::new(100, 64, 0, last),
            ipv6: None,
            ts_fqdn: format!("node{last}.tail123.ts.net"),
            port: 32443,
            spki_sha256: format!("{last:x}").repeat(64),
        };
        let list = |count| (1..=count).map(endpoint).collect::<Vec<_>>();
        let import = |observed, count| plurx_core::sharing::ImportSummary {
            id: uuid::Uuid::new_v4(),
            source_server_id: uuid::Uuid::new_v4(),
            catalogue_epoch: uuid::Uuid::new_v4(),
            source_name: "Fixture".into(),
            claim_id: uuid::Uuid::new_v4(),
            remote_grant_id: None,
            state: "active".into(),
            assignment_generation: 1,
            lifecycle_generation: 1,
            endpoint_generation: 1,
            observed_endpoint_revision: observed,
            endpoints: list(count),
            kind: plurx_core::sharing::ImportKind::Cinema,
        };
        let manifest = |count| PeerEndpointManifest {
            server_id: uuid::Uuid::new_v4(),
            catalogue_epoch: uuid::Uuid::new_v4(),
            revision: 7,
            endpoints: list(count),
        };
        assert_eq!(manifest(6).adoption(&import(None, 4)), Adoption::Newer);
        assert_eq!(manifest(6).adoption(&import(Some(6), 4)), Adoption::Newer);
        assert_eq!(manifest(6).adoption(&import(Some(7), 4)), Adoption::Rest);
        assert_eq!(manifest(6).adoption(&import(Some(7), 6)), Adoption::Known);
        // The administrator's own choice of addresses stays.
        assert_eq!(manifest(6).adoption(&import(Some(7), 3)), Adoption::Known);
        assert_eq!(manifest(4).adoption(&import(Some(7), 4)), Adoption::Known);
        assert_eq!(manifest(6).adoption(&import(Some(8), 4)), Adoption::Known);
    }
    #[test]
    fn sharing_catalogue_cache_key_separates_full_authority_and_request() {
        let summary = plurx_core::sharing::ImportSummary {
            id: uuid::Uuid::new_v4(),
            source_server_id: uuid::Uuid::new_v4(),
            catalogue_epoch: uuid::Uuid::new_v4(),
            source_name: "Fixture".into(),
            claim_id: uuid::Uuid::new_v4(),
            remote_grant_id: Some(uuid::Uuid::new_v4()),
            state: "active".into(),
            assignment_generation: 1,
            lifecycle_generation: 1,
            endpoint_generation: 1,
            observed_endpoint_revision: None,
            endpoints: Vec::new(),
            kind: plurx_core::sharing::ImportKind::Cinema,
        };
        let request = CatalogueRead::Item(
            plurx_core::sharing::SourceId::parse("9007199254740993").expect("large ID"),
        );
        let key = catalogue_cache_key(&summary, 1, &request).expect("key");
        assert_ne!(
            key,
            catalogue_cache_key(&summary, 2, &request).expect("other user")
        );
        assert_ne!(
            key,
            catalogue_cache_key(&summary, 1, &CatalogueRead::Libraries).expect("other operation")
        );
        for field in 0..8 {
            let mut other = summary.clone();
            match field {
                0 => other.id = uuid::Uuid::new_v4(),
                1 => other.source_server_id = uuid::Uuid::new_v4(),
                2 => other.catalogue_epoch = uuid::Uuid::new_v4(),
                3 => other.claim_id = uuid::Uuid::new_v4(),
                4 => other.remote_grant_id = Some(uuid::Uuid::new_v4()),
                5 => other.lifecycle_generation += 1,
                6 => other.assignment_generation += 1,
                _ => other.endpoint_generation += 1,
            };
            assert_ne!(
                key,
                catalogue_cache_key(&other, 1, &request).expect("changed authority")
            );
        }
        let page = |q: &str, cursor: Option<String>| CatalogueRead::Page {
            sort: Default::default(),
            library: plurx_core::sharing::SourceId::parse("1").expect("ID"),
            parent: None,
            q: q.into(),
            cursor,
            limit: 200,
        };
        assert_ne!(
            catalogue_cache_key(&summary, 1, &page("a", None)).expect("filter"),
            catalogue_cache_key(&summary, 1, &page("b", None)).expect("other filter")
        );
        assert_ne!(
            catalogue_cache_key(&summary, 1, &page("a", None)).expect("filter"),
            catalogue_cache_key(&summary, 1, &page("a", Some("opaque".into()))).expect("cursor")
        );
    }
    #[tokio::test]
    async fn sharing_scope_control_capacity_is_independent_and_cancellation_releases() {
        let directory = tempfile::tempdir().expect("control fixture");
        let manager = SharingManager::new(
            Arc::new(CredentialKey::from_bytes([41; 32])),
            directory.path().to_path_buf(),
            Default::default(),
        );
        let catalogue = manager.catalogue_admission.clone();
        let busy = catalogue.acquire(uuid::Uuid::new_v4()).expect("catalogue");
        let controls = manager.scope_control.clone();
        let full = controls
            .clone()
            .try_acquire_many_owned(32)
            .expect("control cap");
        assert!(controls.clone().try_acquire_owned().is_err());
        assert_eq!(catalogue.global.available_permits(), 3);
        drop(full);
        drop(busy);
        let cloned = controls.clone();
        let (started, ready) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let _permit = cloned.try_acquire_owned().expect("control");
            started.send(()).expect("ready");
            std::future::pending::<()>().await;
        });
        ready.await.expect("admitted");
        assert_eq!(controls.available_permits(), 31);
        task.abort();
        let _ = task.await;
        assert_eq!(controls.available_permits(), 32);
    }
}

#[cfg(test)]
mod loop_pacing_tests {
    use super::*;
    fn running_listener_fixture(seed: u8) -> SharingManager {
        SharingManager::new(
            Arc::new(CredentialKey::from_bytes([seed; 32])),
            PathBuf::from("unused-running-listener-fixture"),
            SharingNetworkConfig::default(),
        )
    }
    fn unreadable() -> Result<bool, StoreError> {
        Err(StoreError::Identity("sharing authority unavailable".into()))
    }
    type SwitchRead =
        std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, StoreError>> + Send>>;
    /// Reads answered in order; once exhausted, every read is unreadable.
    fn scripted(results: Vec<Result<bool, StoreError>>) -> impl FnMut() -> SwitchRead {
        let mut queue = std::collections::VecDeque::from(results);
        move || {
            let next = queue.pop_front().unwrap_or_else(unreadable);
            Box::pin(std::future::ready(next))
        }
    }
    fn ready_fence() -> (
        tokio::sync::watch::Sender<crate::serving_fence::ServingState>,
        tokio::sync::watch::Receiver<crate::serving_fence::ServingState>,
    ) {
        tokio::sync::watch::channel(crate::serving_fence::ServingState {
            ready: true,
            loss_generation: 0,
        })
    }
    #[tokio::test(start_paused = true)]
    async fn running_listener_survives_an_unreadable_switch_and_closes_on_a_confirmed_disable() {
        let (stop, shutdown) = (CancellationToken::new(), CancellationToken::new());
        let (_fence, serving) = ready_fence();
        let mut wake = ListenerWake::new(
            serving,
            Box::new(|| plurx_core::store::SharingWatch::Interval),
        );
        // Two missed quorum confirmations, then a readable enable inside the
        // grace: the listener keeps serving and keeps live bodies.
        let manager = running_listener_fixture(43);
        let bodies = manager.begin_lifetime();
        let mut span = UnknownSpan::default();
        let started = tokio::time::Instant::now();
        let reads = scripted(vec![unreadable(), unreadable(), Ok(true)]);
        assert!(
            manager
                .next_look(reads, &mut span, &mut wake, &bodies, &stop, &shutdown)
                .await
        );
        assert!(started.elapsed() < crate::serving_fence::SERVING_FENCE_SESSION_GRACE);
        assert_eq!(manager.status().listener, "listening");
        assert!(!bodies.is_cancelled());
        assert!(!stop.is_cancelled());
        // A switch that stays unreadable past the grace is an outage of this
        // node: the listener closes and bodies end, so a partitioned node
        // cannot keep streaming after a disable written elsewhere.
        let manager = running_listener_fixture(44);
        let bodies = manager.begin_lifetime();
        let mut span = UnknownSpan::default();
        let started = tokio::time::Instant::now();
        assert!(
            !manager
                .next_look(
                    scripted(vec![]),
                    &mut span,
                    &mut wake,
                    &bodies,
                    &stop,
                    &shutdown
                )
                .await
        );
        assert!(started.elapsed() >= crate::serving_fence::SERVING_FENCE_SESSION_GRACE);
        assert_eq!(manager.status().listener, "authority_unavailable");
        assert!(bodies.is_cancelled());
        assert!(stop.is_cancelled());
        // A confirmed disable closes at once.
        let (stop, shutdown) = (CancellationToken::new(), CancellationToken::new());
        let manager = running_listener_fixture(45);
        let bodies = manager.begin_lifetime();
        let mut span = UnknownSpan::default();
        assert!(
            !manager
                .next_look(
                    scripted(vec![Ok(false)]),
                    &mut span,
                    &mut wake,
                    &bodies,
                    &stop,
                    &shutdown
                )
                .await
        );
        assert_eq!(manager.status().listener, "disabled");
        assert!(bodies.is_cancelled());
        assert!(stop.is_cancelled());
    }
    #[tokio::test(start_paused = true)]
    async fn serving_listener_look_keeps_the_listener_through_an_unreadable_read() {
        let manager = running_listener_fixture(46);
        let lifetime = manager.begin_lifetime();
        let (stop, shutdown) = (CancellationToken::new(), CancellationToken::new());
        let (_fence, serving) = ready_fence();
        let mut wake = ListenerWake::new(
            serving,
            Box::new(|| plurx_core::store::SharingWatch::Interval),
        );
        let mut span = UnknownSpan::default();
        // The real read deadline: a read that never answers maps to unknown;
        // the next read answers, so the span recovers.
        let mut first = true;
        let reads = move || -> SwitchRead {
            if std::mem::take(&mut first) {
                Box::pin(enabled_within(
                    std::future::pending::<Result<Option<String>, StoreError>>(),
                    Duration::from_secs(1),
                ))
            } else {
                Box::pin(std::future::ready(Ok(true)))
            }
        };
        assert!(
            manager
                .next_look(reads, &mut span, &mut wake, &lifetime, &stop, &shutdown)
                .await
        );
        assert!(!stop.is_cancelled());
        assert!(!lifetime.is_cancelled());
        assert_eq!(manager.status().listener, "listening");
    }
    /// A6 M3: with a change-driven watch the listener reads the switch only
    /// when its table changes, never on a clock; the change's look then acts
    /// on the answer at once.
    #[tokio::test(start_paused = true)]
    async fn serving_listener_reads_the_switch_only_on_a_change() {
        let manager = running_listener_fixture(47);
        let lifetime = manager.begin_lifetime();
        let (stop, shutdown) = (CancellationToken::new(), CancellationToken::new());
        let (_fence, serving) = ready_fence();
        let change = Arc::new(tokio::sync::Notify::new());
        let armed = Arc::clone(&change);
        let mut wake = ListenerWake::new(
            serving,
            Box::new(move || plurx_core::store::SharingWatch::Notified(Arc::clone(&armed))),
        );
        wake.watch = plurx_core::store::SharingWatch::Notified(Arc::clone(&change));
        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = Arc::clone(&reads);
        let look = move || -> SwitchRead {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(std::future::ready(Ok(false)))
        };
        let mut span = UnknownSpan::default();
        let next = manager.next_look(look, &mut span, &mut wake, &lifetime, &stop, &shutdown);
        tokio::pin!(next);
        assert!(
            tokio::time::timeout(Duration::from_secs(3_600), next.as_mut())
                .await
                .is_err(),
            "an hour without a change reads nothing"
        );
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 0);
        change.notify_one();
        assert!(!next.await, "the change's look sees the disable and closes");
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(manager.status().listener, "disabled");
        assert!(stop.is_cancelled());
    }
    #[test]
    fn only_a_revoking_term_revokes_and_the_member_floor_never_does() {
        assert_eq!(
            SharingObservation::of_term::<()>(Ok(false)),
            SharingObservation::Revoked
        );
        assert_eq!(
            SharingObservation::of_term::<()>(Err(())),
            SharingObservation::Unknown
        );
        assert_eq!(
            SharingObservation::of_term::<()>(Ok(true)),
            SharingObservation::Current
        );
        // A leaderless window answers the floor `false`: an outage, not a revocation.
        assert_eq!(
            SharingObservation::of_floor::<()>(Ok(false)),
            SharingObservation::Unknown
        );
        assert_eq!(
            SharingObservation::of_floor::<()>(Err(())),
            SharingObservation::Unknown
        );
        assert_eq!(
            SharingObservation::of_floor::<()>(Ok(true)),
            SharingObservation::Current
        );
    }
    #[test]
    fn serving_listener_observer_takes_every_look_through_next_look() {
        let source = include_str!("sharing.rs");
        let start = source.find("async fn observe_listener(").expect("observer");
        let end = start
            + source[start..]
                .find("async fn next_look<")
                .expect("next_look");
        let observer = &source[start..end];
        assert!(observer.contains(".next_look(look, &mut span,"));
        assert!(!observer.contains("enabled(state.store.as_ref()).await"));
    }
    #[test]
    fn sharing_claim_schedule_refreshes_healthy_active_imports_at_the_backoff_ceiling() {
        assert_eq!(claim_retry_delay(0, true), ACTIVE_IMPORT_REFRESH);
        assert_eq!(claim_retry_delay(0, false), Duration::from_secs(5));
        for (attempts, base) in [(1, 10), (2, 20), (3, 40), (4, 60), (9, 60)] {
            for active in [false, true] {
                let delay = claim_retry_delay(attempts, active);
                assert!(
                    delay >= Duration::from_secs(base) && delay < Duration::from_secs(base + 1),
                    "attempt {attempts}: {delay:?}"
                );
            }
        }
    }
    /// A4: with sharing off, the listener and claim loops look at the switch
    /// every poll on every node. They look through the node's applied
    /// settings view (a replica answers it locally under its serving proof;
    /// a standalone view counts a `view` read and a direct Store read counts
    /// nothing here), and an off switch is still acted on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sharing_idle_loops_read_the_switch_from_the_applied_view() {
        use plurx_core::store::{AppliedTable, SqliteStore, ViewSource};
        let directory = tempfile::tempdir().expect("idle loop fixture");
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        store
            .put_setting(setting_keys::SHARING_ENABLED, "false")
            .await
            .expect("sharing off");
        let mut state = crate::state::AppState::new_unhooked(
            "sharing-idle".to_owned(),
            Arc::clone(&store),
            crate::dirs::Dirs {
                artwork: directory.path().join("artwork"),
                transcode: directory.path().join("transcode"),
                cache: directory.path().join("cache"),
                subs: directory.path().join("subs"),
                runtime_cache: directory.path().join("runtime"),
                renditions: directory.path().join("renditions"),
            },
            "sharing-node".to_owned(),
            Default::default(),
            Default::default(),
            Arc::new(crate::logbuf::LogBuffer::new(16)),
        );
        // A view of its own, so no other component's reads land in its
        // counters.
        state.applied = plurx_core::store::AppliedView::authority(Arc::clone(&store));
        let manager = Arc::new(SharingManager::new(
            Arc::new(CredentialKey::from_bytes([41; 32])),
            directory.path().to_path_buf(),
            Default::default(),
        ));
        let view_reads = || {
            state
                .applied
                .observation()
                .view_total(AppliedTable::Settings, ViewSource::View)
        };
        let before = view_reads();
        let shutdown = CancellationToken::new();
        let run = tokio::spawn(Arc::clone(&manager).run(state.clone(), shutdown.clone()));
        let claims = tokio::spawn(Arc::clone(&manager).claim_loop(state.clone(), shutdown.clone()));
        tokio::time::timeout(Duration::from_secs(5), async {
            while manager.status().listener != "disabled" || view_reads() < before + 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("both loops look at the switch through the view and act on it");
        assert_eq!(
            state
                .applied
                .observation()
                .view_total(AppliedTable::Settings, ViewSource::Authority),
            0,
            "no idle look asked the authority"
        );
        shutdown.cancel();
        run.await.expect("listener loop");
        claims.await.expect("claim loop");
    }
    #[tokio::test(start_paused = true)]
    async fn sharing_local_enable_wakes_idle_loops_before_their_remote_polls() {
        let directory = tempfile::tempdir().expect("wake fixture");
        let manager = SharingManager::new(
            Arc::new(CredentialKey::from_bytes([41; 32])),
            directory.path().to_path_buf(),
            Default::default(),
        );
        let shutdown = CancellationToken::new();
        let within = |started: tokio::time::Instant, bound: Duration| {
            let elapsed = started.elapsed();
            elapsed >= bound && elapsed < bound + Duration::from_millis(10)
        };
        // Written before either loop waits: the permit is kept, not lost.
        let started = tokio::time::Instant::now();
        manager.enablement_written(true);
        assert!(manager.listener_idle(&shutdown).await);
        assert!(manager.claims_idle(None, &shutdown).await);
        assert_eq!(started.elapsed(), Duration::ZERO);
        // Written while the claim loop sleeps.
        let started = tokio::time::Instant::now();
        let (woken, ()) = tokio::join!(manager.claims_idle(None, &shutdown), async {
            tokio::task::yield_now().await;
            manager.enablement_written(true);
        });
        assert!(woken);
        assert!(manager.listener_idle(&shutdown).await);
        assert_eq!(started.elapsed(), Duration::ZERO);
        // A disable cancels bodies and wakes nothing; only the polls end the
        // wait, as they do for a write made on another node.
        manager.enablement_written(false);
        let started = tokio::time::Instant::now();
        assert!(manager.listener_idle(&shutdown).await);
        assert!(within(started, LISTENER_IDLE_POLL));
        let started = tokio::time::Instant::now();
        assert!(manager.claims_idle(None, &shutdown).await);
        assert!(within(started, CLAIM_IDLE_POLL));
        // A known due time sooner than the poll ends the sleep then, and one
        // past it never stretches the poll.
        let started = tokio::time::Instant::now();
        assert!(
            manager
                .claims_idle(Some(started + Duration::from_secs(3)), &shutdown)
                .await
        );
        assert!(within(started, Duration::from_secs(3)));
        let started = tokio::time::Instant::now();
        assert!(
            manager
                .claims_idle(Some(started + ACTIVE_IMPORT_REFRESH), &shutdown)
                .await
        );
        assert!(within(started, CLAIM_IDLE_POLL));
        shutdown.cancel();
        assert!(!manager.listener_idle(&shutdown).await);
        assert!(!manager.claims_idle(None, &shutdown).await);
    }
}

/// Honour a typed peer wait inside a read's own deadline, which this owns: a
/// `Busy` answer (the Source's or ingress's 429 with Retry-After, or this
/// receiver's own catalogue admission) is waited out and the same read asked
/// again while the wake still fits before `deadline`; each attempt is bounded
/// by the same deadline. A read the deadline cuts off after a wait reports
/// that wait, never a bare timeout, so the caller can still answer the viewer
/// "retry shortly". Every other answer comes back as it came.
pub(crate) async fn honour_peer_wait<T, Read, Reading>(
    deadline: tokio::time::Instant,
    mut read: Read,
) -> Result<T, crate::sharing_client::PeerError>
where
    Read: FnMut() -> Reading,
    Reading: std::future::Future<Output = Result<T, crate::sharing_client::PeerError>>,
{
    use crate::sharing_client::PeerError;
    let mut waited = None;
    for attempt in 0..PEER_WAIT_ATTEMPTS {
        let answer = match tokio::time::timeout_at(deadline, read()).await {
            Ok(answer) => answer,
            // A hung read after a wait is reported as that wait: busy is
            // still the honest advice ("try again shortly").
            Err(_) => return Err(waited.unwrap_or(PeerError::Unavailable)),
        };
        match answer {
            Err(PeerError::Busy { retry_after_secs }) if attempt + 1 < PEER_WAIT_ATTEMPTS => {
                let busy = PeerError::Busy { retry_after_secs };
                // The Source's wait, doubled per attempt, plus jitter so
                // viewers that met the same busy answer do not return in step.
                let wait =
                    Duration::from_secs(retry_after_secs.max(1) << attempt) + peer_wait_jitter();
                let wake = tokio::time::Instant::now() + wait;
                if wake >= deadline {
                    return Err(busy);
                }
                waited = Some(busy);
                tokio::time::sleep_until(wake).await;
            }
            answer => return answer,
        }
    }
    Err(waited.unwrap_or(PeerError::Unavailable))
}

/// A busy read is asked at most this many times in all, inside its deadline.
const PEER_WAIT_ATTEMPTS: u32 = 3;
/// Up to half a second, so viewers that met one busy answer spread out.
fn peer_wait_jitter() -> Duration {
    Duration::from_millis((uuid::Uuid::new_v4().as_u128() % 500) as u64)
}
