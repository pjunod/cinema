//! Server identity, first-run setup, settings, and scan status.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::extract::{FromRef, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use plurx_core::auth;
#[cfg(test)]
use plurx_core::cluster::replication_status::DbSnapshotHistogram;
use plurx_core::cluster::replication_status::{
    DbSnapshotMetricsSnapshot, DB_SNAPSHOT_HISTOGRAM_BOUNDS_NANOS,
};
use plurx_core::domain::{PlaybackEvent, PlaybackEventQuery};
use plurx_core::metadata::genres::GenreBackfillReport;
use plurx_core::store::{keys, Store};
use serde::{Deserialize, Serialize};

use super::activity_shared::SharedPlayback;
use super::auth::LoginResponse;
use super::error::ApiError;
use super::extract::{AdminUser, AuthUser};
use super::internal_activity::{
    ActivityDelivery, PeerActivityOutcome, ReceiverProcessedRow, SharedPeerActivity,
    SourceProcessedRow,
};
use crate::state::{AppState, IntegrationMetrics, ScanStatus, StoreMetricsCache, StoreMetricsView};

#[derive(Serialize)]
pub struct ServerInfo {
    /// Additive capability-document features this server reads
    /// ([`plurx_core::playback::CAPABILITY_FEATURES`]).
    pub capability_features: &'static [&'static str],
    pub decoder_compaction_contract: &'static str,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_aware_auto_protocol: Option<String>,
    pub name: String,
    /// Bare semver — clients compare this.
    pub version: &'static str,
    /// Git description of the exact build ("v0.1.0-14-gc0ffee"), for support.
    pub build: &'static str,
    /// Source date (SOURCE_DATE_EPOCH, else commit time, else compile time),
    /// always present — the fallback when `build` is "unknown".
    pub built_at: &'static str,
    pub instance_id: String,
    /// Stable local identity used to distinguish this node's LAN records.
    pub node_id: String,
    /// True when discovery publishes one record per configured cluster node.
    pub cluster_advertisement: bool,
    /// The `cluster.present_nodes` switch: whether Plex-family clients are
    /// shown each cluster node rather than the one server they form. It has
    /// no effect on a server outside a cluster.
    pub present_nodes: bool,
    /// The one address people use for the web app (`cluster.public_url`).
    /// Absent when none is set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,
    /// Explicit cluster configuration or a persisted network member.
    pub cluster_enabled: bool,
    pub uptime_seconds: u64,
    /// True when no users exist yet — the web app shows first-run setup.
    pub setup_required: bool,
    /// True when an Android APK is published (so the web UI shows the download
    /// link on Android). See `web::android_apk_path`.
    pub android_app: bool,
    /// Whether the web client's Auto controller may change rungs after the
    /// server's initial playback decision. Public because every signed-in web
    /// viewer needs the same node-wide playback policy.
    pub playback_auto_abr: bool,
    pub playback_display_aware_auto: bool,
    /// Whether Android television clients may request a same-resolution mode
    /// matching the delivery cadence.
    pub display_mode_match: bool,
}

/// Store-free discovery policy, available even while a learner cannot serve identity.
pub(crate) async fn discovery_eligibility(
    State(state): State<AppState>,
) -> impl axum::response::IntoResponse {
    (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(crate::discovery::Eligibility {
            advertise: crate::discovery::visible(state.cluster.role().standing),
        }),
    )
}

/// GET /api/v1/server — public; drives the client's setup-vs-login decision.
///
/// It stays credential-free in both directions: a client probing an unknown
/// candidate must not attach a saved token, and this response must not carry
/// anything a stranger should not read. The cluster's other ingress origins
/// are therefore not here — see `GET /api/v1/cluster/ingress`.
pub async fn server_info(State(state): State<AppState>) -> Result<Json<ServerInfo>, ApiError> {
    let instance_id = state.store.instance_id().await?;
    let name = configured_server_name(&state).await?;
    let setup_required = state.store.count_users().await? == 0;
    let android_app = super::web::android_apk_path(&state.system.data_dir).is_some();
    let settings = state
        .applied
        .setting_values(&[
            keys::PLAYBACK_DISPLAY_MODE_MATCH,
            keys::CLUSTER_PRESENT_NODES,
            keys::CLUSTER_PUBLIC_URL,
        ])
        .await?;
    let setting = |key: &str| settings.get(key).map(String::as_str);
    let display_mode_match =
        setting(keys::PLAYBACK_DISPLAY_MODE_MATCH).is_some_and(|value| value.trim() == "1");
    Ok(Json(ServerInfo {
        capability_features: plurx_core::playback::CAPABILITY_FEATURES,
        decoder_compaction_contract: plurx_core::playback::DECODER_COMPACTION_CONTRACT,
        display_aware_auto_protocol: Some("route-v1".to_owned()),
        name,
        version: crate::version::SEMVER,
        build: crate::version::BUILD,
        built_at: crate::version::BUILT_AT,
        instance_id,
        node_id: state.node_id.clone(),
        cluster_advertisement: state.cluster_advertisement,
        present_nodes: plurx_core::store::stored_switch(
            setting(keys::CLUSTER_PRESENT_NODES),
            false,
        ),
        public_url: super::public_url::stored(setting(keys::CLUSTER_PUBLIC_URL)),
        cluster_enabled: state
            .cluster
            .deployment_enabled(state.cluster_advertisement),
        uptime_seconds: state.started_at.elapsed().as_secs(),
        setup_required,
        android_app,
        // Always on. Still emitted so shipped clients keep their Auto path.
        playback_auto_abr: true,
        playback_display_aware_auto: true,
        display_mode_match,
    }))
}

/// The server name an operator configured (Settings first, then config).
async fn configured_server_name(state: &AppState) -> Result<String, ApiError> {
    Ok(state
        .applied
        .setting(keys::SERVER_NAME)
        .await?
        .unwrap_or_else(|| state.server_name.clone()))
}

/// Which machine a signed-in client is talking to.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct ServerNodeDto {
    /// The answering node's short hostname (`lab6`): the name the cluster
    /// roster shows for it. Absent when the machine has no usable name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// What to call this server: the operator's chosen name when one is set,
    /// otherwise the hostname — the LAN picker's rule — and the configured
    /// name only when neither exists. Clients show this as is.
    pub display_name: String,
    /// Whether this node is a member of a cluster, by the rule that decides
    /// whether Plex-family clients may be shown it. The web app names the node
    /// in its header only then.
    pub cluster_member: bool,
}

/// GET /api/v1/server/node — any signed-in user.
///
/// Settings used to name every server "plurx": clients could only show
/// `/api/v1/server`'s `name`, the shipped default shared by every node. The
/// machine name lives here rather than there because `/server` is answered to
/// anyone who can reach the port, and a hostname is not a stranger's business.
pub async fn server_node(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ServerNodeDto>, ApiError> {
    let name = configured_server_name(&state).await?;
    let hostname = state.node_hostname.clone();
    Ok(Json(ServerNodeDto {
        display_name: plurx_core::config::server_display_name(&name, hostname.as_deref()),
        hostname,
        cluster_member: crate::discovery::member_node_id(
            state
                .cluster
                .deployment_enabled(state.cluster_advertisement),
            state.cluster.role().standing,
            &state.node_id,
        )
        .is_some(),
    }))
}

/// The optional sections a signed-in client may list in its navigation.
///
/// Each client builds its top-level navigation from this, so a section whose
/// switch is off is not offered. The switches themselves live in the
/// admin-only `/settings`; this is the read every viewer needs, carrying
/// nothing but the four booleans. It decides presentation only: the routes
/// stay reachable and answer with their own "turned off" state.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct FeaturesDto {
    /// Live TV (`live_tv.enabled`).
    pub live_tv: bool,
    /// Recordings follow the DVR switch (`dvr.enabled`).
    pub recordings: bool,
    /// Libraries shared with this server: by other Cinemas (`sharing_enabled`)
    /// or from Plex servers (`plex_source_enabled`).
    pub shared_libraries: bool,
    /// Library channels (`library_channels.enabled`).
    pub library_channels: bool,
}

impl FeaturesDto {
    /// The only settings `from_snapshot` reads.
    const KEYS: [&'static str; 5] = [
        keys::LIVE_TV_ENABLED,
        keys::DVR_ENABLED,
        keys::SHARING_ENABLED,
        keys::PLEX_SOURCE_ENABLED,
        keys::LIBRARY_CHANNELS_ENABLED,
    ];

    /// Read with the same parsers `/settings` uses, so the navigation and the
    /// Settings switches can never disagree about one stored value.
    pub(crate) fn from_snapshot(settings: &BTreeMap<String, String>, node_id: &str) -> Self {
        let setting = |key: &str| settings.get(key).map(String::as_str);
        Self {
            live_tv: crate::live_tv::LiveTvConfig::from_snapshot(settings, node_id).enabled,
            recordings: crate::live_tv::DvrConfig::from_snapshot(settings).enabled,
            shared_libraries: [keys::SHARING_ENABLED, keys::PLEX_SOURCE_ENABLED]
                .into_iter()
                .any(|key| plurx_core::store::stored_switch(setting(key), false)),
            library_channels: plurx_core::store::stored_switch(
                setting(keys::LIBRARY_CHANNELS_ENABLED),
                false,
            ),
        }
    }
}

/// GET /api/v1/features — any signed-in user.
pub async fn features(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<FeaturesDto>, ApiError> {
    // Every client reads this on each home load, so it names its five keys
    // instead of taking the whole settings table, which grows with the
    // catalogue. One snapshot keeps them mutually consistent.
    let settings = state.applied.setting_values(&FeaturesDto::KEYS).await?;
    Ok(Json(FeaturesDto::from_snapshot(&settings, &state.node_id)))
}

#[derive(Deserialize)]
pub struct SetupRequest {
    pub username: String,
    pub password: String,
}

/// POST /api/v1/setup — create the first (admin) user. Allowed only while no
/// users exist; auto-logs-in on success.
pub async fn setup(
    State(state): State<AppState>,
    Json(req): Json<SetupRequest>,
) -> Result<Json<LoginResponse>, ApiError> {
    let proof_ticket = state.cache_only_admin_proofs.authentication_ticket();
    if state.store.count_users().await? > 0 {
        return Err(ApiError::Conflict("setup already completed".into()));
    }
    if req.username.trim().is_empty() {
        return Err(ApiError::BadRequest("username required".into()));
    }
    super::auth::validate_new_password(&req.password)?;
    let hash = super::auth::hash_password_bounded(&state.password_capacity, req.password).await?;
    let user = state
        .store
        .create_user(req.username.trim(), &hash, true)
        .await?;

    let token = auth::generate_token().map_err(|e| ApiError::Internal(e.to_string()))?;
    let token_hash = auth::hash_token(&token);
    state
        .store
        .create_token(&token_hash, user.id, Some("setup"))
        .await?;
    state
        .cache_only_admin_proofs
        .record_authenticated(proof_ticket, token_hash, &user);
    Ok(Json(LoginResponse {
        token,
        user: user.into(),
    }))
}

/// Copy cleanup reasons and reserved charge from the same retained runtime role.
/// These diagnostics confer no closure or settlement authority.
#[derive(Serialize)]
pub struct CopyCleanupHoldDto {
    pub preparation_id: uuid::Uuid,
    pub graph_id: Option<uuid::Uuid>,
    pub reason_code: &'static str,
    pub reason: &'static str,
    pub held_resources: plurx_core::adaptive_resources::ResourceVector,
}

#[cfg(target_os = "linux")]
fn copy_cleanup_holds(
    runtime: &plurx_core::adaptive_resources::runtime::NodeResourceRuntime,
) -> Option<Vec<CopyCleanupHoldDto>> {
    use plurx_core::adaptive_resources::runtime::copy_vod::CopyCleanupHoldReason;
    Some(
        runtime
            .copy_cleanup_holds()?
            .into_iter()
            .map(|hold| {
                let (reason_code, reason) = match hold.reason {
                    CopyCleanupHoldReason::UncertainLaunch => {
                        ("uncertain_launch", "Process launch outcome is unknown")
                    }
                    CopyCleanupHoldReason::PoisonedTerminal => {
                        ("poisoned_terminal", "Parser terminal record is unavailable")
                    }
                    CopyCleanupHoldReason::LostTaskTerminal => {
                        ("lost_task_terminal", "Parser terminal result is missing")
                    }
                    CopyCleanupHoldReason::AbandonedTask => (
                        "abandoned_task",
                        "Parser task did not finish with a known result",
                    ),
                    CopyCleanupHoldReason::FailedPipeClose => {
                        ("failed_pipe_close", "Pipe closure could not be confirmed")
                    }
                    CopyCleanupHoldReason::FailedSourceClose => (
                        "failed_source_close",
                        "Source closure could not be confirmed",
                    ),
                    CopyCleanupHoldReason::FailedParserKill => (
                        "failed_parser_kill",
                        "Child termination is pending another cleanup attempt",
                    ),
                    CopyCleanupHoldReason::UnboundRootIdentity => (
                        "unbound_root_identity",
                        "Process identity could not be bound to custody",
                    ),
                    CopyCleanupHoldReason::TerminalIdentityMismatch => (
                        "terminal_identity_mismatch",
                        "Parser start and terminal records disagree",
                    ),
                    CopyCleanupHoldReason::ValidationRejected => (
                        "validation_rejected",
                        "Copy cleanup records could not be validated",
                    ),
                };
                CopyCleanupHoldDto {
                    preparation_id: hold.preparation_id,
                    graph_id: hold.graph_id,
                    reason_code,
                    reason,
                    held_resources: hold.held_resources,
                }
            })
            .collect(),
    )
}

#[cfg(not(target_os = "linux"))]
fn copy_cleanup_holds(
    _runtime: &plurx_core::adaptive_resources::runtime::NodeResourceRuntime,
) -> Option<Vec<CopyCleanupHoldDto>> {
    None
}

/// Node-local ownership and service diagnostics for the selected playback paths.
/// Absence or failure carries no physical accounting evidence.
#[derive(Serialize)]
pub struct ResourceOwnershipDto {
    pub state: &'static str,
    pub scope: &'static str,
    pub unreconciled_custody: Option<bool>,
    /// Rows of ended work, which `unreconciled_custody` leaves out.
    pub ended_custody: Option<plurx_core::adaptive_resources::runtime::EndedCustodyDiagnostics>,
    /// Whether startup found a cgroup root for finite producers, and why not.
    pub producer_containment:
        Option<plurx_core::adaptive_resources::runtime::ProducerContainmentDiagnostics>,
    pub accounting: Option<plurx_core::adaptive_resources::LedgerSnapshot>,
    pub history: Option<plurx_core::resource_history::HistoryDiagnostics>,
    pub planning: Option<plurx_core::adaptive_resources::runtime::PlanningOwnershipDiagnostics>,
    pub copy_cleanup: Option<Vec<CopyCleanupHoldDto>>,
    /// Active admitted local Linux file bodies. Slack describes the original
    /// per-read deadline. A service row carries no cleanup authority.
    pub local_direct_service: Option<Vec<plurx_core::resource_observation::ServiceObservation>>,
}
impl ResourceOwnershipDto {
    fn read(state: &AppState) -> Self {
        let scope = "selected_linux_owned_playback";
        let Some(runtime) = state.resource_runtime.as_ref() else {
            return Self {
                state: "not_installed",
                scope,
                unreconciled_custody: None,
                ended_custody: None,
                producer_containment: None,
                accounting: None,
                history: None,
                planning: None,
                copy_cleanup: None,
                local_direct_service: None,
            };
        };
        let unreconciled_custody = Some(runtime.has_unreconciled_custody());
        let ended_custody = Some(runtime.ended_custody());
        let producer_containment = runtime.producer_containment();
        #[cfg(target_os = "linux")]
        let local_direct_service = state.transcode.local_direct_service(Instant::now());
        #[cfg(not(target_os = "linux"))]
        let local_direct_service = None;
        match runtime.accounting() {
            Ok(accounting) => Self {
                state: "available",
                scope,
                unreconciled_custody,
                ended_custody,
                producer_containment,
                accounting: Some(accounting),
                history: runtime.history_diagnostics(),
                planning: runtime.planning_ownership_diagnostics(),
                copy_cleanup: copy_cleanup_holds(runtime),
                local_direct_service,
            },
            Err(_) => Self {
                state: "accounting_unavailable",
                scope,
                unreconciled_custody,
                ended_custody,
                producer_containment,
                accounting: None,
                history: runtime.history_diagnostics(),
                planning: runtime.planning_ownership_diagnostics(),
                copy_cleanup: copy_cleanup_holds(runtime),
                local_direct_service,
            },
        }
    }
}

#[derive(Serialize)]
pub struct SystemDto {
    pub platform: &'static str,
    /// Measured effective constraints where supported. An unset limit is the
    /// machine's own (MemTotal, fs.nr_open); only containment that cannot be
    /// read is tagged Unknown.
    pub resource_limits: plurx_core::resource_limits::EffectiveLimits,
    pub resource_graphs: plurx_core::process::observation::ManagedGraphSnapshot,
    pub resource_ownership: ResourceOwnershipDto,
    pub application_executable: Option<String>,
    pub runtime_location: Option<String>,
    pub graphics_devices: Vec<plurx_core::transcode::GraphicsDevice>,
    pub encoder_device_bindings: Vec<plurx_core::transcode::EncoderDeviceBinding>,
    pub transcoding_facts: Vec<crate::ffmpeg_support::TranscodingFact>,
    pub additional_media_support: Vec<crate::ffmpeg_support::MediaSupport>,
    pub ffmpeg_support: crate::ffmpeg_support::SupportReport,
    pub node_id: String,
    pub hwaccel_requested: String,
    pub hwaccel_restart_required: bool,
    pub transcoder_optimization: crate::transcoder_optimization::Status,
    pub name: String,
    /// This node's short hostname; see [`ServerInfo::hostname`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// See [`ServerInfo::display_name`].
    pub display_name: String,
    pub version: &'static str,
    pub build: &'static str,
    pub built_at: &'static str,
    pub instance_id: String,
    pub uptime_seconds: u64,
    pub users: i64,
    pub libraries: usize,
    pub active_transcodes: usize,
    /// Worker-local compatibility, separate from saved preference and external
    /// visual/client qualification. Reading never launches a child process.
    pub macos_video_processing: serde_json::Value,
    pub linux_dolby_processing: serde_json::Value,
    /// Advisory only: recent login traffic looks like an untrusted reverse
    /// proxy collapsed distinct clients onto one throttle address.
    pub login_proxy_advisory: bool,
    /// Backend and watch-state convergence, projected without membership data.
    pub replication: plurx_core::cluster::replication_status::ReplicationStatus,
    /// Hardware encoder slots in use, and the cap
    /// (`transcode.max_hw_sessions`). Reported as a pair because either number
    /// alone is unreadable: a start refused while this says 0 of 2 is a very
    /// different bug from one refused at 2 of 2.
    pub hw_slots_in_use: usize,
    pub hw_slots_max: usize,
    /// Sessions speech inference holds beside those in use; any other request
    /// for one takes it back.
    pub hw_slots_speech: usize,
    /// Blocked-GET admission: what is parked, the ceiling it is against, and
    /// why requests were turned away. Reported for the same reason the
    /// hardware slots are reported as a pair, and then some — see
    /// [`BlockedGetsDto`].
    pub blocked_gets: BlockedGetsDto,
    /// Recent targeted-scan requests from other applications, newest last.
    /// The one place an operator can see that Curator is actually talking to
    /// plurx — and what it asked for — without reading the log.
    pub scan_requests: Vec<crate::state::ScanRequestRecord>,
    /// The integration at a glance: has another application ever reached
    /// plurx, and when did it last.
    ///
    /// `scan_requests` above only holds requests that got as far as a
    /// library — a path-mapping mistake is rejected before one exists, so a
    /// server being called constantly and rejecting everything looks
    /// identical there to one nobody is calling. These counters tell those
    /// two apart, which is the difference between "fix Curator's path
    /// mapping" and "check Curator's URL and key".
    pub integration: IntegrationDto,
    /// What the libraries' storage reads at, last time anyone measured. The
    /// input side of the pipeline, and until this existed the only side that
    /// had never been measured — which is why a source the box could not read
    /// fast enough surfaced as a *client* stall and sent everyone to look at
    /// the encoder.
    pub storage: crate::storeprobe::StorageReport,
    /// What session create did with the plan each client handed it
    /// (PLAYBACK-CAPS-V2-PLAN §4.5).
    pub plan_derivation: PlanDerivationDto,
    #[serde(flatten)]
    pub info: crate::state::SystemInfo,
}

/// Blocked-GET admission on this node.
///
/// A segment GET that arrives before its media exists parks rather than
/// failing, under a per-viewer cap and a node-wide one. When either refuses,
/// the client gets a 503 — and until this existed that 503 was the end of the
/// trail: nothing on the node said how many requests were parked, what ceiling
/// they were against, or which of the two caps had turned anything away.
///
/// So all five numbers are reported together, because no subset answers the
/// question an operator actually has. `waiting` without `cap` cannot tell a
/// node at its limit from one nowhere near it. `cap` without the refusals
/// cannot tell a ceiling that is doing its job from one sized for a different
/// machine. And the two refusal classes folded together cannot tell one
/// client's seek storm — `session_busy`, the per-viewer cap doing exactly what
/// it is for — from a genuinely full node, which is `pool_full` and the only
/// one of the two that argues for raising the setting.
///
/// The counters are cumulative for the life of the process; `waiting` and
/// `cap` are current.
#[derive(Serialize)]
pub struct BlockedGetsDto {
    pub waiting: usize,
    pub cap: usize,
    pub admitted: u64,
    /// One viewer at its own ceiling. Many of these with a low `waiting` is a
    /// client asking for too much at once, not a node under pressure.
    pub refused_session_busy: u64,
    /// The node at its ceiling. This is the one that argues for a larger cap.
    pub refused_pool_full: u64,
}

/// Create's reconciliation of the client's plan with the server's, counted
/// for this process.
///
/// Two numbers to watch, and they say opposite things. `legacy_trusted`
/// falling to zero is the migration finishing: every build on the fleet now
/// sends the capabilities its plan was derived from, so the server is the
/// only decider again. `mismatched` rising off zero is a client that started
/// disagreeing with a plan derived from its own claims — nothing breaks
/// (the server's plan is used, and a create is never refused over this), but
/// it is the first sign a shipped build's caps and its player have drifted
/// apart.
#[derive(Serialize)]
pub struct PlanDerivationDto {
    /// Creates whose body carried no caps document at all, so the client's
    /// `preserve_dolby_vision`/`hdr10` echo was trusted as before. This is
    /// the straggler count: zero means every build on the fleet has moved.
    pub legacy_trusted: u64,
    /// Creates that carried a caps document this server could not read — an
    /// unknown `v`, or one with nothing in it. Counted apart from
    /// `legacy_trusted` because it is a different problem with a different
    /// fix: a client that has adopted the document and is getting it wrong,
    /// rather than one that has not adopted it yet.
    pub unusable_caps: u64,
    /// Creates whose plan was re-derived from the caps in the body.
    pub rederived: u64,
    /// Of those, how many disagreed with the client, with no named override
    /// to explain it.
    pub mismatched: u64,
    /// Of those, how many carried a named override (`compatible_hdr_base`,
    /// `force`) — a legitimate, client-declared departure from the plan.
    pub overridden: u64,
}

#[derive(Serialize)]
pub struct IntegrationDto {
    /// Scan requests received from other applications, ever (this process).
    pub notifications_received: u64,
    /// Scans started, by what asked for one.
    pub scans_by_trigger: std::collections::BTreeMap<String, u64>,
    /// When the last targeted scan request arrived, and who said it was
    /// from. `None` means none has, this run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_notification_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_notification_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_correlation_id: Option<String>,
}

/// GET /api/v1/system (admin) — environment diagnostics for the settings
/// page: paths, ffmpeg, detected encoders, counts.
pub async fn system_info(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<SystemDto>, ApiError> {
    let requests = state.jobs.scan_requests().await;
    let last = requests.last();
    let (by_trigger, notifications) = state.jobs.metrics().snapshot();
    let (hw_in_use, hw_max) = state.transcode.hardware_slots().await;
    let replication = state.cluster.replication_status().await;
    let hwaccel_requested = state
        .applied
        .setting(&crate::state::node_hwaccel_key(&state.node_id))
        .await?;
    let optimization =
        crate::transcoder_optimization::status(&state.system, &state.transcode).await;
    let hwaccel_restart_required = (hwaccel_requested.is_some()
        && hwaccel_requested != state.system.hwaccel_override)
        || optimization.restart_required;
    let name = state
        .applied
        .setting(keys::SERVER_NAME)
        .await?
        .unwrap_or_else(|| state.server_name.clone());
    let hostname = state.node_hostname.clone();
    let ffmpeg_support = crate::ffmpeg_support::report(&state.system).await;
    let current_preference = state
        .applied
        .setting(keys::HWACCEL)
        .await?
        .unwrap_or_default();
    let encoder = state.transcode.encoder_for_preference(&current_preference);
    let transcoding_facts = crate::ffmpeg_support::transcoding_facts(
        &state.system,
        &ffmpeg_support,
        encoder,
        state.transcode.macos_video_processing_enabled(),
        hw_max > 0,
    );
    let executable = std::env::current_exe().ok();
    Ok(Json(SystemDto {
        platform: std::env::consts::OS,
        resource_limits: plurx_core::resource_limits::snapshot(),
        resource_graphs: plurx_core::process::observation::managed_graphs(),
        resource_ownership: ResourceOwnershipDto::read(&state),
        application_executable: executable.as_ref().map(|path| path.display().to_string()),
        runtime_location: executable
            .as_ref()
            .and_then(|path| path.parent())
            .map(|path| path.display().to_string()),
        graphics_devices: state.system.encoders.graphics_devices.clone(),
        encoder_device_bindings: state.system.encoders.device_bindings.clone(),
        transcoding_facts,
        additional_media_support: ffmpeg_support.additional_media_support.clone(),
        ffmpeg_support,
        node_id: state.node_id.clone(),
        hwaccel_requested: hwaccel_requested.unwrap_or_else(|| state.system.hwaccel_pref.clone()),
        hwaccel_restart_required,
        transcoder_optimization: optimization,
        display_name: plurx_core::config::server_display_name(&name, hostname.as_deref()),
        name,
        hostname,
        version: crate::version::SEMVER,
        build: crate::version::BUILD,
        built_at: crate::version::BUILT_AT,
        instance_id: state.store.instance_id().await?,
        uptime_seconds: state.started_at.elapsed().as_secs(),
        users: state.store.count_users().await?,
        libraries: state.catalogue.list_libraries().await?.len(),
        active_transcodes: state.transcode.active_sessions().await,
        macos_video_processing: state.transcode.macos_video_diagnostics(),
        linux_dolby_processing: state.transcode.linux_dolby_diagnostics(),
        login_proxy_advisory: state.trusted_proxies.is_empty()
            && state.login_throttle.unconfigured_proxy_advisory(),
        replication,
        hw_slots_in_use: hw_in_use,
        hw_slots_max: hw_max,
        hw_slots_speech: state.transcode.admissions().yielding_in_use(),
        blocked_gets: {
            let pool = state.transcode.blocked_get_metrics_handle().snapshot();
            BlockedGetsDto {
                waiting: pool.waiting,
                cap: pool.cap,
                admitted: pool.admitted,
                refused_session_busy: pool.refused(crate::waitpool::WaitRefused::SessionBusy),
                refused_pool_full: pool.refused(crate::waitpool::WaitRefused::PoolFull),
            }
        },
        scan_requests: requests.clone(),
        integration: IntegrationDto {
            notifications_received: notifications,
            scans_by_trigger: by_trigger
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v))
                .collect(),
            last_notification_at: last.map(|r| r.at),
            last_notification_source: last.and_then(|r| r.source.clone()),
            last_correlation_id: last.and_then(|r| r.correlation_id.clone()),
        },
        storage: state.storage.read().await.clone(),
        plan_derivation: {
            let (legacy_trusted, unusable_caps, rederived, mismatched, overridden) =
                super::hls::plan_derivation::snapshot();
            PlanDerivationDto {
                legacy_trusted,
                unusable_caps,
                rederived,
                mismatched,
                overridden,
            }
        },
        info: {
            let mut info = (*state.system).clone();
            info.tone_map.census = Some(tone_map_census_view(&state).await);
            // Proved after boot when the startup probe failed.
            info.hdr10_passthrough_vaapi = state.transcode.hdr10_passthrough_vaapi();
            info
        },
    }))
}

#[derive(Deserialize)]
pub struct HardwarePreferenceRequest {
    pub node_id: String,
    pub preference: String,
}

/// Save for this node only. Activation waits for restart so the encoder and
/// its probed HDR graph change together; active sessions retain their plan.
pub async fn update_hardware_preference(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(request): Json<HardwarePreferenceRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if request.node_id != state.node_id {
        return Err(ApiError::Conflict(
            "The request reached a different server node. Reload System settings and try again."
                .into(),
        ));
    }
    if !matches!(
        request.preference.as_str(),
        "auto" | "nvenc" | "qsv" | "vaapi" | "videotoolbox" | "software"
    ) {
        return Err(ApiError::BadRequest("Unknown transcoding backend".into()));
    }
    state
        .store
        .put_setting(
            &crate::state::node_hwaccel_key(&state.node_id),
            &request.preference,
        )
        .await?;
    let optimization =
        crate::transcoder_optimization::status(&state.system, &state.transcode).await;
    Ok(Json(serde_json::json!({
        "node_id": state.node_id,
        "preference": request.preference,
        "restart_required": Some(request.preference.as_str()) != state.system.hwaccel_override.as_deref()
            || (request.preference == "auto" && optimization.restart_required),
    })))
}

#[derive(Deserialize)]
pub struct OptimizeTranscoderRequest {
    pub node_id: String,
}

pub async fn optimize_transcoder(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(request): Json<OptimizeTranscoderRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if request.node_id != state.node_id {
        return Err(ApiError::Conflict(
            "The request reached a different server node. Reload System settings.".into(),
        ));
    }
    crate::transcoder_optimization::start(
        state.store.clone(),
        state.node_id.clone(),
        state.runtime_cache_dir.clone(),
        state.system.clone(),
        state.transcode.clone(),
    )
    .await
    .map_err(ApiError::Conflict)?;
    Ok(Json(serde_json::json!({"running": true})))
}

#[derive(Serialize)]
pub struct MediaShapeDto {
    pub probed: i64,
    pub unprobed: i64,
    pub hdr: Vec<(String, i64)>,
    pub hdr_4k: Vec<(String, i64)>,
    pub codecs: Vec<(String, i64)>,
    pub over_segmented_floor: i64,
    pub max_bitrate: Option<i64>,
}

/// GET /api/v1/system/library-shape (admin) — what the libraries actually hold.
///
/// Its own route rather than a field on `/system` because it is a table scan.
/// `/system` is polled by the settings page every few seconds; a census that
/// rides along with it would put a scan of every file behind a UI timer.
pub async fn library_shape(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<MediaShapeDto>, ApiError> {
    let s = state.catalogue.media_shape().await?;
    Ok(Json(MediaShapeDto {
        probed: s.probed,
        unprobed: s.unprobed,
        hdr: s.hdr,
        hdr_4k: s.hdr_4k,
        codecs: s.codecs,
        over_segmented_floor: s.over_segmented_floor,
        max_bitrate: s.max_bitrate,
    }))
}

/// Measure every library's storage and record the result on `state`.
///
/// Runs only when an admin asks (`remeasure_storage`), never at start: it
/// reads media from every root without a source lease, so it must not run
/// unattended beside playback. Roots come from the library table rather
/// than from a config path: what matters is the storage plurx will actually
/// read media from, which is exactly the set of paths libraries point at.
async fn probe_storage(state: AppState, sustained_secs: f64) {
    let roots: Vec<std::path::PathBuf> = match state.store.list_libraries().await {
        Ok(libs) => libs.into_iter().flat_map(|l| l.paths).collect(),
        Err(e) => {
            tracing::warn!(error = %e, "storage probe: could not list libraries");
            return;
        }
    };
    if roots.is_empty() {
        return;
    }
    let mut report = crate::storeprobe::probe(roots, sustained_secs).await;
    report.judge();
    for m in &report.mounts {
        // One line per mount, at info: this is the kind of fact someone reads
        // the log to find, and burying it at debug would mean it is only ever
        // seen by someone who already suspected storage.
        tracing::info!(
            roots = %m.roots.join(", "),
            read_mbps = m.read_bps.map(|b| b / 1e6),
            seek_ms = m.seek_ms,
            cache_suspect = m.cache_suspect,
            note = m.note.as_deref().unwrap_or(""),
            "storage probe"
        );
    }
    *state.storage.write().await = report;
}

#[derive(Deserialize, Default)]
pub struct StorageQuery {
    /// Seconds of continuous reading, per mount, on top of the quick probe.
    /// Absent or `0` is the quick probe alone. This costs real I/O — seconds
    /// × the read rate × the number of mounts — so it is opt-in.
    #[serde(default)]
    pub sustained: Option<f64>,
}

/// The longest a sustained probe may be asked to run, per mount. A diagnostic
/// that can be told to read for an hour is a denial-of-service with a nice UI.
const SUSTAINED_MAX_SECS: f64 = 120.0;

/// POST /api/v1/system/storage (admin) — re-measure and return the new
/// numbers. Synchronous, because the caller asked for a measurement and an
/// immediate 200 with the *old* figures would be worse than a slow one.
pub async fn remeasure_storage(
    _admin: AdminUser,
    State(state): State<AppState>,
    Query(q): Query<StorageQuery>,
) -> Result<Json<crate::storeprobe::StorageReport>, ApiError> {
    let sustained = q.sustained.unwrap_or(0.0).clamp(0.0, SUSTAINED_MAX_SECS);
    probe_storage(state.clone(), sustained).await;
    Ok(Json(state.storage.read().await.clone()))
}

/// The encoder the tone-map census pairs graphs with: the one production
/// sessions use, without a store read. On "auto" that is the transcoder
/// optimiser's fastest family (the manager's encoder override), which is also
/// what the boot probe paired its graphs with; resolving the bare preference
/// against the capabilities would pick a different family on a node with
/// more than one.
fn tone_map_census_encoder(state: &AppState) -> plurx_core::transcode::Encoder {
    state
        .transcode
        .encoder_for_preference(&state.system.hwaccel_pref)
}

/// The key this node's census result is stored under now.
fn tone_map_census_key(state: &AppState) -> crate::pipeprobe::CensusKey {
    crate::pipeprobe::CensusKey::for_node(
        state.system.ffmpeg_version.as_deref().unwrap_or("unknown"),
        tone_map_census_encoder(state),
    )
}

/// Where census results live: node-local, under the data directory, because
/// they describe this machine's GPU and ffmpeg and nothing else.
fn tone_map_census_root(state: &AppState) -> std::path::PathBuf {
    std::path::Path::new(&state.system.data_dir).join("tone-map-census")
}

async fn tone_map_census_view(state: &AppState) -> crate::pipeprobe::CensusView {
    let mut view = state
        .tone_map_census
        .view(&tone_map_census_root(state), tone_map_census_key(state))
        .await;
    view.node_id = state.node_id.clone();
    view
}

/// GET /api/v1/system/tone-map/census (admin) — the census's live status and
/// this node's stored result. The same object `GET /api/v1/system` carries as
/// `tone_map.census`; its own route so the System row can poll a run without
/// re-reading every other diagnostic.
pub async fn tone_map_census(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Json<crate::pipeprobe::CensusView> {
    Json(tone_map_census_view(&state).await)
}

/// POST /api/v1/system/tone-map/census (admin) — queue a census run. Returns
/// 202 at once; the run waits for a background hardware permit, yields to any
/// viewer, and reports on the GET. 409 while one is already queued or running.
pub async fn start_tone_map_census(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<(StatusCode, Json<crate::pipeprobe::CensusView>), ApiError> {
    let Some((generation, stop)) = state.tone_map_census.begin() else {
        return Err(ApiError::Conflict(
            "a tone-map census is already queued or running on this node".to_owned(),
        ));
    };
    let encoder = tone_map_census_encoder(&state);
    let slot = crate::pipeprobe::AdmissionSlot {
        admissions: state.transcode.admissions(),
        heavy: state.transcode.background_heavy_gate(),
        hardware_max: state.transcode.max_hw_sessions().await,
        software_budget: state.transcode.software_budget().await,
        hardware: encoder != plurx_core::transcode::Encoder::Software,
    };
    let plan = crate::pipeprobe::CensusPlan {
        encoder,
        selected: state.system.tone_map.selected(),
        key: tone_map_census_key(&state),
        root: tone_map_census_root(&state),
    };
    let census = Arc::clone(&state.tone_map_census);
    let runtime_cache = state.runtime_cache_dir.clone();
    tracing::info!(
        encoder = encoder.family_name(),
        "tone-map census requested by an administrator"
    );
    tokio::spawn(async move {
        crate::pipeprobe::run_census(&census, generation, stop, slot, &runtime_cache, plan).await;
    });
    Ok((
        StatusCode::ACCEPTED,
        Json(tone_map_census_view(&state).await),
    ))
}

/// POST /api/v1/system/tone-map/census/stop (admin) — stop a queued or
/// running census. Its child is killed and its permit released; the status
/// moves to `stopped` once that has happened.
pub async fn stop_tone_map_census(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Json<crate::pipeprobe::CensusView> {
    state.tone_map_census.stop();
    Json(tone_map_census_view(&state).await)
}

/// GET /api/v1/system/tone-map/census/stills/{name} (admin) — one saved still
/// of the stored result. Only a name the current result lists is served.
pub async fn tone_map_census_still(
    _admin: AdminUser,
    State(state): State<AppState>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Result<axum::response::Response, ApiError> {
    let path = state
        .tone_map_census
        .still_path(
            &tone_map_census_root(&state),
            tone_map_census_key(&state),
            &name,
        )
        .await
        .ok_or(ApiError::NotFound("no such census still"))?;
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::NotFound("no such census still"))?;
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, "image/png"),
            (axum::http::header::CACHE_CONTROL, "private, no-store"),
        ],
        bytes,
    )
        .into_response())
}

/// POST /api/v1/system/search-index/rebuild (admin) — recreate the derived
/// search index from cluster-authoritative item rows on every voter.
pub async fn rebuild_search_index(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let indexed_items = state.store.rebuild_search_index().await?;
    Ok(Json(serde_json::json!({
        "ok": true,
        "indexed_items": indexed_items
    })))
}

#[derive(Deserialize)]
pub struct LogsQuery {
    /// Minimum severity to include ("error" … "trace"). Default: everything
    /// the server's log filter captured.
    #[serde(default = "default_log_level")]
    pub level: String,
    #[serde(default = "default_log_limit")]
    pub limit: usize,
    /// `general` is Settings → System; `cluster` is the isolated membership
    /// and Raft ring on Settings → Cluster.
    #[serde(default)]
    pub scope: String,
}

fn default_log_level() -> String {
    "trace".to_owned()
}
fn default_log_limit() -> usize {
    500
}

/// GET /api/v1/system/logs (admin) — recent log lines, oldest first.
pub async fn logs(
    _admin: AdminUser,
    State(state): State<AppState>,
    Query(q): Query<LogsQuery>,
) -> Json<Vec<crate::logbuf::LogEntry>> {
    let buffer = match q.scope.as_str() {
        "cluster" => &state.cluster_logs,
        "sharing" => &state.sharing_logs,
        _ => &state.logs,
    };
    Json(buffer.tail(&q.level, q.limit.min(2000)))
}

#[derive(Deserialize)]
pub struct PlaybackEventsQuery {
    pub since: Option<i64>,
    pub event: Option<String>,
    #[serde(default = "default_playback_event_limit")]
    pub limit: i64,
}

fn default_playback_event_limit() -> i64 {
    500
}

/// GET /api/v1/system/playback-events (admin) — newest node-local playback
/// observations first. The Store applies the final 2,000-row cap too, so a
/// future caller cannot bypass this handler's bound.
pub async fn playback_events(
    _admin: AdminUser,
    State(state): State<AppState>,
    Query(query): Query<PlaybackEventsQuery>,
) -> Result<Json<Vec<PlaybackEvent>>, ApiError> {
    Ok(Json(
        state
            .store
            .playback_events(&bounded_playback_query(query))
            .await?,
    ))
}

fn bounded_playback_query(query: PlaybackEventsQuery) -> PlaybackEventQuery {
    PlaybackEventQuery {
        since_ms: query.since,
        event: query.event,
        limit: query.limit.clamp(1, 2_000),
        ..PlaybackEventQuery::default()
    }
}

/// A client-side playback problem the browser reports back to the server.
///
/// Why this exists: when a browser refuses a stream — Safari rejecting a codec,
/// or a direct-play file it won't progressive-play — *nothing runs server-side
/// to fail*, so `Settings → Logs` stays empty and the failure is invisible
/// unless the user opens dev tools. Forwarding the browser's own error here puts
/// it in the same log the admin already reads. All fields optional so the client
/// can send only what's relevant; everything is length-clipped before logging.
/// Server telemetry the Apple client last polled before a freeze. The server
/// replaces these values with a live join when the named session still
/// exists; keeping the snapshot closes the race where recovery supersedes the
/// session before this best-effort beacon arrives.
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ClientServerSnapshot {
    pub observed_age_ms: Option<i64>,
    pub recent_speed: Option<f64>,
    pub ahead_seconds: Option<i64>,
    pub ahead_bytes: Option<i64>,
    pub suspended: Option<bool>,
    pub hold_reason: Option<String>,
    pub delivered_bps: Option<i64>,
    pub delivered_idle_ms: Option<i64>,
    pub readrate: Option<f64>,
    pub suspend_count: Option<i64>,
    pub progress_idle_ms: Option<i64>,
    pub published_end_ms: Option<i64>,
    pub produced_end_ms: Option<i64>,
    pub playlist_target_ms: Option<i64>,
    pub budget_anchor_sequence: Option<u64>,
    pub demand_observation_age_ms: Option<i64>,
    pub fetched_end_ms: Option<i64>,
    pub fetched_segment: Option<i64>,
    pub first_retained_segment: Option<i64>,
    pub playlist_shape: Option<String>,
    pub last_request: Option<String>,
    pub last_request_idle_ms: Option<i64>,
}

/// AVPlayer and access-log state captured at the same monotonic sample that
/// declared a stall. All fields are optional because direct files, older OS
/// releases, and a not-yet-started HLS item expose different subsets.
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ClientPlaybackSnapshot {
    pub position_ms: Option<i64>,
    pub runway: Option<f64>,
    pub time_control_status: Option<String>,
    pub waiting_reason: Option<String>,
    pub playback_buffer_empty: Option<bool>,
    pub playback_likely_to_keep_up: Option<bool>,
    pub playback_buffer_full: Option<bool>,
    pub media_requests: Option<i64>,
    pub downloaded_duration: Option<f64>,
    pub bytes_transferred: Option<i64>,
    pub transfer_duration: Option<f64>,
    pub observed_bitrate_bps: Option<f64>,
    pub indicated_bitrate_bps: Option<f64>,
    pub access_stalls: Option<i64>,
    pub server: Option<ClientServerSnapshot>,
}

/// Last control snapshot the server accepted before a legacy client recovery.
/// M2 keeps the legacy recovery authoritative, but preserving this join makes
/// shadow comparisons possible without inferring client state after the fact.
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ClientControlSnapshot {
    pub generation: Option<String>,
    pub control_epoch: Option<u64>,
    pub sequence: Option<u64>,
    pub demand: Option<String>,
    pub render_state: Option<String>,
    pub position_ms: Option<i64>,
    pub buffered_through_ms: Option<i64>,
    pub observed_download_bps: Option<u64>,
    pub observation: Option<ClientControlObservation>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ClientControlObservation {
    pub dropped_frames: Option<u64>,
    pub decoder_state: Option<String>,
    pub error_code: Option<String>,
    pub error_detail: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ClientTransportRecord {
    pub command_id: String,
    pub action: String,
    pub origin: String,
    pub reason: String,
    pub intent_generation: Option<u64>,
    pub position_ms: Option<i64>,
    pub desired_before: Option<bool>,
    pub desired_after: Option<bool>,
    pub media_paused: Option<bool>,
    pub media_ended: Option<bool>,
    pub client_timestamp_ms: Option<i64>,
}

fn deserialize_optional_client_file_id<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    struct FileId(
        #[serde(deserialize_with = "super::reading::deserialize_i64_number_or_text")] i64,
    );
    Option::<FileId>::deserialize(deserializer).map(|id| id.map(|id| id.0))
}

mod frame_drop;

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ClientLog {
    /// Bounded numeric frame-drop incident; retained in playback-event extra.
    frame_drop: Option<frame_drop::ClientFrameDrop>,
    pub transport: Option<ClientTransportRecord>,
    /// "error" | "warn" — anything but "error" logs at WARN.
    pub level: String,
    /// Short machine tag: "playback_failed" | "stream_rejected" | "hls_fatal" |
    /// "stall" | "stall_recovery".
    pub event: String,
    /// Human-readable summary (e.g. "format not supported by this browser").
    pub message: String,
    /// Delivery path in play at the time: "direct_play" | "remux" | "transcode".
    pub method: Option<String>,
    /// `HTMLMediaElement.error.code` (1..=4), when the failure is a media error.
    pub code: Option<i64>,
    /// Title being played, for cross-referencing with the library.
    pub title: Option<String>,
    /// File id being played. Native clients use numbers; web route IDs use
    /// exact decimal strings to preserve the full signed 64-bit range.
    #[serde(default, deserialize_with = "deserialize_optional_client_file_id")]
    pub file_id: Option<i64>,
    /// Source video codec the decision picked, e.g. "hevc" — the usual Safari culprit.
    pub vcodec: Option<String>,
    /// Stream URL (query/token stripped by the client).
    pub src: Option<String>,
    /// Source position for an uncaught browser error.
    pub line: Option<u64>,
    pub col: Option<u64>,
    /// Browser stack, retained only as a bounded single log-line field.
    pub stack: Option<String>,
    /// Extra detail (hls.js error type, stall verdict, …).
    pub detail: Option<String>,
    /// Bounded JSON from the client route and settlement sample. The browser
    /// sends film coordinates and at most four ranges of each kind; this is
    /// diagnostic evidence, never authority for server publication.
    pub seek_trace: Option<String>,
    /// Browser label the client computed ("Safari" | "Chrome" | …).
    pub ua: Option<String>,
    /// Legacy decoder identity, when independently observed. MediaCapabilities
    /// efficiency predictions must not populate this field.
    pub decode_hw: Option<bool>,
    /// MediaCapabilities prediction for the delivered output tuple, not a
    /// measurement of active playback or its platform decoder.
    pub decode_supported: Option<bool>,
    pub decode_smooth: Option<bool>,
    pub decode_power_efficient: Option<bool>,
    // -- playback measurements (M0) ------------------------------------------
    // These are the point of the beacons. Without them the log records THAT a
    // stream stalled and not the one number that says why, which is how much
    // was buffered when it did. Unknown fields are dropped by serde, so a
    // measurement the client sends and this struct doesn't name is a
    // measurement nobody ever sees — the reason these are listed explicitly.
    /// Which playback attempt this belongs to (one per stream start/restart),
    /// so a seek's numbers never contaminate a cold start's.
    pub attempt: Option<String>,
    /// Why that attempt began: cold-start · resume · seek · audio · quality ·
    /// fallback.
    pub reason: Option<String>,
    /// Seconds of decoded video ahead of the playhead at the moment reported.
    pub runway: Option<f64>,
    /// The playhead (`currentTime`) in seconds at the moment reported.
    pub position: Option<f64>,
    /// The media element's buffered ranges, `start-end` in seconds, comma
    /// separated, at most eight.
    pub buffered: Option<String>,
    /// Time from click to first frame, in ms (the `ttff` event).
    pub ms: Option<i64>,
    /// hls.js's bandwidth estimate, in kb/s.
    pub bandwidth: Option<i64>,
    /// Target height of the stream in play.
    pub height: Option<i64>,
    /// Encoder the server reported for this session.
    pub encoder: Option<String>,
    /// Live HLS session to join with node-local server telemetry. Web clients
    /// historically call this `session`; the alias keeps that field additive.
    #[serde(alias = "session")]
    pub session_id: Option<String>,
    /// Exact local completed-body claim; never inferred from bandwidth or detail.
    pub(crate) link_sample: Option<super::hls::link_receipts::ClientLinkSample>,
    pub(crate) candidate_recovery: Option<super::hls::candidate_recovery::ClientRecoverySample>,
    /// Correlated AVPlayer and last-polled server state for stall attribution.
    pub snapshot: Option<ClientPlaybackSnapshot>,
    /// Client-reported last accepted protocol state preceding this event.
    /// It is evidence, not an authoritative server join.
    pub control: Option<ClientControlSnapshot>,
    /// Current trigger state sampled immediately before legacy recovery.
    pub control_trigger: Option<ClientControlSnapshot>,
    // -- what the client was handed, and what it had claimed -----------------
    // A `stream_rejected` report used to say only that the browser refused the
    // stream. These three are what separate a decoder that could not keep up
    // from a server that sent a profile the client never claimed — which is
    // the failure the 2026-09-02 Profile 7 observation actually was, reported
    // for two days as a browser fault.
    /// `delivered_dynamic_range` from the create response this session came
    /// back with — the server's own answer, relayed.
    pub delivered_range: Option<String>,
    /// `delivered_dolby_vision_profile` from the same response: the profile
    /// the served bytes carry, which for a converted stream is not the
    /// source's.
    pub delivered_dv_profile: Option<i64>,
    /// The Dolby Vision profiles this client enumerated, as the CSV its caps
    /// document is built from (`"5,8"`). Split here rather than on the wire so
    /// a client that grows a profile does not need a new field.
    pub declared_dv_profiles: Option<String>,
    /// How a prepared switch ended at its seam, with the evidence the client
    /// measured (plan ruling 3: the processed upgrade leaves the Developer
    /// tab only after twenty clean, fully measured switches per platform).
    pub(crate) prepared_seam: Option<ClientPreparedSeam>,
}

/// One `prepared_seam` report. Every field is the client's observation; the
/// server counts them (`plurx_playback_preparation_seams_*`) and decides
/// nothing from them.
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub(crate) struct ClientPreparedSeam {
    platform: String,
    outcome: String,
    /// The ±2 s window around the commit was sampled end to end.
    frames_complete: bool,
    dropped_frames: Option<u64>,
    /// Audio continuity was measured by an instrument of its own, not
    /// inferred from the picture.
    audio_observed: bool,
    /// The change also took an ordinary reopen.
    reopened: bool,
}

impl ClientPreparedSeam {
    /// The counted report, or `None` for a platform or outcome outside the
    /// vocabulary (a newer client's word is dropped, not guessed at).
    pub(crate) fn report(
        &self,
    ) -> Option<(
        crate::playback_control::ClientPlatform,
        crate::playback_control::PreparedSeamReport,
    )> {
        use crate::playback_control::ClientPlatform;
        let platform = match self.platform.as_str() {
            "web" => ClientPlatform::Web,
            "apple" => ClientPlatform::Apple,
            "android" => ClientPlatform::Android,
            "linux" => ClientPlatform::Linux,
            _ => return None,
        };
        let outcome = crate::playback_control::PREPARED_SEAM_OUTCOMES
            .iter()
            .position(|known| *known == self.outcome)?;
        Some((
            platform,
            crate::playback_control::PreparedSeamReport {
                outcome,
                frames_complete: self.frames_complete,
                dropped_frames: self.dropped_frames,
                audio_observed: self.audio_observed,
                reopened: self.reopened,
            },
        ))
    }
}

/// Whether the session a `prepared_seam` report names is a processed Dolby
/// Vision / HDR10-E successor, read from its durable recipe: the server's own
/// record of what that successor delivers, so the processed upgrade's bar
/// counts its own switches (review 3 S4) without a new beacon field and for
/// every client version. Bounded: a read that misses its budget, or a session
/// with no route (a refused successor that never committed), counts as an
/// ordinary switch.
///
/// A read-only observer, so it reads the node's applied view (E1c, §6.1).
async fn prepared_seam_session_processed(state: &AppState, session_id: &str) -> bool {
    let read = tokio::time::timeout(
        std::time::Duration::from_millis(250),
        crate::media_sessions::read_media_session_route_view(
            &state.applied,
            crate::media_sessions::RouteReadSite::Observer,
            session_id,
        ),
    )
    .await;
    let Ok(Ok(crate::media_sessions::RouteViewAnswer {
        route: Some(route), ..
    })) = read
    else {
        return false;
    };
    serde_json::from_str::<crate::media_sessions::RemoteStartRequest>(&route.recipe_json).is_ok_and(
        |recipe| {
            recipe.request.dv_processing_destination.is_some()
                || recipe
                    .candidate_catalog
                    .is_some_and(|catalog| catalog.candidate.processed_dv)
        },
    )
}

/// Sustained rate and burst allowance for `/client-log`, in reports per minute.
///
/// The log ring holds 2000 lines, so a browser that hits an error in a loop can
/// erase every other line in it in seconds — destroying precisely the history an
/// operator opened the page to read. That is not hypothetical: a stranded
/// hls.js instance polling a playlist that never ends fires a fatal error on a
/// timer, and there was no bound on how many of those could pile up.
const CLIENT_LOG_USER_PER_MIN: u32 = 240;
const CLIENT_LOG_GLOBAL_PER_MIN: u32 = 1_000;
const CLIENT_LOG_USER_BUCKETS_MAX: usize = 4_096;

/// One bucket in the two-tier limiter. Per-user buckets prevent one viewer
/// silencing another; the global bucket bounds total pressure on the log ring.
struct LogBucket {
    tokens: f64,
    per_minute: u32,
    /// `None` until the first report — `Instant` has no const constructor.
    last: Option<std::time::Instant>,
    /// Reports dropped since the last admitted one, so the gap is reported
    /// rather than silently swallowed.
    suppressed: u64,
}

impl LogBucket {
    /// Take a token. `Some(n)` means record this report and mention that `n`
    /// were dropped before it; `None` means drop it.
    fn admit(&mut self, now: std::time::Instant) -> Option<u64> {
        let elapsed = self
            .last
            .map(|t| now.saturating_duration_since(t).as_secs_f64())
            .unwrap_or(0.0);
        self.last = Some(now);
        self.tokens =
            (self.tokens + elapsed * (self.per_minute as f64 / 60.0)).min(self.per_minute as f64);
        if self.tokens < 1.0 {
            self.suppressed = self.suppressed.saturating_add(1);
            return None;
        }
        self.tokens -= 1.0;
        Some(std::mem::take(&mut self.suppressed))
    }
}

impl LogBucket {
    fn new(per_minute: u32) -> Self {
        Self {
            tokens: per_minute as f64,
            per_minute,
            last: None,
            suppressed: 0,
        }
    }
}

struct ClientLogLimiter {
    global: LogBucket,
    users: HashMap<i64, LogBucket>,
}

impl ClientLogLimiter {
    fn new() -> Self {
        Self {
            global: LogBucket::new(CLIENT_LOG_GLOBAL_PER_MIN),
            users: HashMap::new(),
        }
    }

    fn admit(&mut self, user_id: i64, now: std::time::Instant) -> Option<u64> {
        if !self.users.contains_key(&user_id) && self.users.len() >= CLIENT_LOG_USER_BUCKETS_MAX {
            let oldest_id = self
                .users
                .iter()
                .min_by_key(|(_, bucket)| bucket.last)
                .map(|(id, _)| *id);
            if let Some(id) = oldest_id {
                if let Some(evicted) = self.users.remove(&id) {
                    self.global.suppressed =
                        self.global.suppressed.saturating_add(evicted.suppressed);
                }
            }
        }
        let user_suppressed = self
            .users
            .entry(user_id)
            .or_insert_with(|| LogBucket::new(CLIENT_LOG_USER_PER_MIN))
            .admit(now)?;
        match self.global.admit(now) {
            Some(global_suppressed) => Some(user_suppressed.saturating_add(global_suppressed)),
            None => {
                // The global bucket counted this report. Preserve any older
                // per-user gap that was just collected, so the next admitted
                // report still prints every suppressed event exactly once.
                if let Some(bucket) = self.users.get_mut(&user_id) {
                    bucket.suppressed = bucket.suppressed.saturating_add(user_suppressed);
                }
                None
            }
        }
    }
}

static CLIENT_LOG_LIMITER: std::sync::LazyLock<std::sync::Mutex<ClientLogLimiter>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(ClientLogLimiter::new()));

#[cfg(test)]
struct ClientLogCaptureHook {
    message: &'static str,
    captured: tokio::sync::oneshot::Sender<()>,
    release: tokio::sync::oneshot::Receiver<()>,
}

#[cfg(test)]
static CLIENT_LOG_CAPTURE_HOOK: std::sync::Mutex<Option<ClientLogCaptureHook>> =
    std::sync::Mutex::new(None);

/// Pause one client-log request after its authenticated network identity has
/// been captured but before the detached telemetry work is started.
#[cfg(test)]
pub(super) fn pause_next_client_log_after_capture(
    message: &'static str,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (captured_tx, captured_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    *CLIENT_LOG_CAPTURE_HOOK
        .lock()
        .expect("client-log hook lock") = Some(ClientLogCaptureHook {
        message,
        captured: captured_tx,
        release: release_rx,
    });
    (captured_rx, release_tx)
}

/// POST /api/v1/client-log — any signed-in user. Records one browser playback
/// error into the server log ring so it surfaces in `Settings → Logs`. Bounded
/// by per-field clipping and by a global rate limit (this is diagnostics, not an
/// audit trail), and tagged with the `plurxd::client` target so it's visibly a
/// client report.
pub async fn client_log(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    headers: HeaderMap,
    super::network::RemoteAddress(remote): super::network::RemoteAddress,
    Json(mut ev): Json<ClientLog>,
) -> axum::response::Response {
    let suppressed = match CLIENT_LOG_LIMITER.lock() {
        Ok(mut limiter) => limiter.admit(user.id, std::time::Instant::now()),
        // Fail open: a poisoned lock must not silence diagnostics.
        Err(_) => Some(0),
    };
    // Still 204 when dropped. The client is reporting, not asking, and an error
    // response would only give it something new to report about.
    let Some(suppressed) = suppressed else {
        return StatusCode::NO_CONTENT.into_response();
    };
    let line = client_log_line(&ev, suppressed);

    // Both WARN and ERROR clear the default `info` filter, so either shows in
    // the admin log without the operator touching PLURX_LOG.
    if ev.level.eq_ignore_ascii_case("error") {
        tracing::error!(target: "plurxd::client", "{line}");
    } else {
        tracing::warn!(target: "plurxd::client", "{line}");
    }

    if let Some((platform, report)) = ev
        .prepared_seam
        .as_ref()
        .and_then(ClientPreparedSeam::report)
    {
        let processed = match ev.session_id.as_deref() {
            Some(session) => prepared_seam_session_processed(&state, session).await,
            None => false,
        };
        crate::playback_control::record_prepared_seam(platform, processed, report);
    }
    let mut event = client_playback_event(&ev, user.id);
    // A first frame or a failure report settles the start attempt this
    // node opened for the viewer and file (C-08 M5 row 4); any other beacon
    // about a play in progress keeps that play alive. The beacon's own
    // `file_id`: the session join below may replace it with the session's.
    if let Some(file_id) = event.file_id {
        state.start_attempts.client_event(
            user.id,
            file_id,
            &event.event,
            event.method.as_deref(),
            event.reason.as_deref(),
            std::time::Instant::now(),
        );
        // Plan ruling 3: processed Dolby Vision is an upgrade after the
        // first frame. The viewer's first picture for a session this node
        // owns starts its upgrade, if the create left one waiting.
        if event.event == "ttff" {
            if let Some(session) = event.session_id.as_deref() {
                super::hls::processed_upgrade::note_first_frame(&state, user.id, session);
            }
        }
        // The same report also settles the create it answers (G1): carry that
        // create's attempt id on the beacon, and record the first frame as a
        // row of its own. Matched by the session the report names, so two
        // devices of one viewer on one title settle their own creates.
        let session = event.session_id.clone();
        if let Some(settled) = state.start_attempts.settle(
            user.id,
            file_id,
            session.as_deref(),
            &event.event,
            std::time::Instant::now(),
        ) {
            carry_create_attempt(&mut event, &settled.attempt);
            if settled.outcome == crate::playstart::SettledOutcome::Presented {
                crate::telemetry::emit(
                    Arc::clone(&state.store),
                    crate::playstart::presented_event(
                        &settled.attempt,
                        (user.id, file_id),
                        settled.session.as_deref(),
                        event.method.as_deref(),
                        event.ms,
                        event.reason.as_deref(),
                        event.at_unix_ms,
                    ),
                );
            }
        }
    }
    // Deliberately not `ev.ua`: the class must come from the same input the
    // read paths use, or the prior is written under a key nothing reads.
    // The same derivation labels `plurx_ttff_ms{client}`, and it is taken
    // here rather than from the identity below because that one is `None`
    // for an IPv6 peer, and a start time is a start time on any address.
    let client = super::network::client_class(&headers);
    let mut network = super::network::identity(&headers, remote);
    if let Some(ref mut id) = network {
        id.user_id = Some(user.id);
        id.credential_generation = Some(plurx_core::domain::CredentialGeneration::derive(
            user.id,
            user.created_at,
            &user.password_hash,
        ));
    }
    let mut link_sample = ev.link_sample.take();
    let acknowledged_link = if link_sample.as_ref().is_some_and(|sample| sample.negative) {
        let sample = link_sample.take();
        if let (Some(identity), Some(sample)) = (network.as_ref(), sample.as_ref()) {
            state
                .link_receipts
                .accept_negative_for_ack(&state, identity, ev.session_id.as_deref(), sample)
                .await
        } else {
            None
        }
    } else {
        None
    };
    let recovery_sample = ev.candidate_recovery.take();
    let acknowledged_recovery =
        if let (Some(identity), Some(sample)) = (network.as_ref(), recovery_sample.as_ref()) {
            super::hls::candidate_recovery::accept_sample(
                &state,
                identity,
                ev.session_id.as_deref(),
                sample,
            )
            .await
        } else {
            None
        };
    if let Some(identity) = network.clone().filter(|_| link_sample.is_some()) {
        let proof_state = state.clone();
        let proof_session = ev.session_id.clone();
        tokio::spawn(async move {
            // The claim itself is the owner's in-memory receipt: it is what
            // later proves a fresh transfer (an upgrade) or backs a Link
            // negative's acknowledgement (D6). It is also kept as
            // per-network history.
            let Some(sample) = link_sample else {
                return;
            };
            let Some(value) = proof_state
                .link_receipts
                .accept(&proof_state, &identity, proof_session.as_deref(), &sample)
                .await
            else {
                return;
            };
            // A client-reported link sample is a prior, not a
            // record anything waits on: losing one costs a
            // slightly staler estimate, so the failure is counted
            // and rate-limit logged rather than propagated to a
            // detached task nobody joins.
            crate::store_result::observe(
                crate::store_result::Operation::ObserveCandidateLink,
                crate::store_result::Discard::BestEffort,
                proof_state
                    .store
                    .observe_candidate_link(&value, crate::media_sessions::unix_ms())
                    .await,
            );
        });
    }
    #[cfg(test)]
    let capture_hook = {
        let mut hook = CLIENT_LOG_CAPTURE_HOOK
            .lock()
            .expect("client-log hook lock");
        if hook.as_ref().is_some_and(|hook| hook.message == ev.message) {
            hook.take()
        } else {
            None
        }
    };
    #[cfg(test)]
    if let Some(hook) = capture_hook {
        let _ = hook.captured.send(());
        let _ = hook.release.await;
    }
    let marker_placeholder = vod_marker_prewarm_placeholder(&event)
        .map(|(file_id, method)| (file_id, method.to_owned()));
    let progressive_ambiguous = marker_placeholder
        .as_ref()
        .is_some_and(|(file_id, _)| state.streams.contains_delivery(user.id, *file_id));
    // Priors on only: the acknowledged negative's attributed measured-Link
    // verdict for this network. Folded after the answer, in the task below,
    // so the native recovery's 250 ms wait never covers this write.
    let (acknowledged_link, measured_link_prior) = match acknowledged_link {
        Some(ack) => (Some(ack.receipt), ack.measured_prior),
        None => (None, None),
    };
    let transcode = Arc::clone(&state.transcode);
    let store = Arc::clone(&state.store);
    let user_id = user.id;
    tokio::spawn(async move {
        if let Some(observation) = measured_link_prior {
            crate::store_result::observe(
                crate::store_result::Operation::ObserveMeasuredLinkPrior,
                crate::store_result::Discard::BestEffort,
                store.observe_network_prior(&observation).await,
            );
        }
        // The shipped clients send this historical placeholder without a
        // session id. Correlate it by authenticated user, file and delivery
        // method to exactly one VOD ledger; that ledger then waits for a
        // server-observed landing before emitting the authoritative result.
        if let Some((file_id, method)) = marker_placeholder {
            if !progressive_ambiguous
                && transcode
                    .consume_vod_marker_prewarm_placeholder(user_id, file_id, &method)
                    .await
            {
                return;
            }
        }
        let session_id = event.session_id.clone();
        let info = match session_id.as_deref() {
            Some(session_id) => transcode.session_status(session_id).await,
            None => None,
        };
        emit_client_playback_event(store, event, info.as_ref(), network, Some(client));
    });
    let mut response = StatusCode::NO_CONTENT.into_response();
    if let Some(value) =
        acknowledged_recovery.and_then(|event| axum::http::HeaderValue::from_str(&event).ok())
    {
        response
            .headers_mut()
            .insert("x-plurx-recovery-accepted", value);
    }
    if let Some(value) =
        acknowledged_link.and_then(|nonce| axum::http::HeaderValue::from_str(&nonce).ok())
    {
        response
            .headers_mut()
            .insert("x-plurx-link-accepted", value);
    }
    response
}

fn vod_marker_prewarm_placeholder(event: &PlaybackEvent) -> Option<(i64, &str)> {
    let method = event.method.as_deref()?;
    if event.event != "marker_prewarm"
        || event.detail.as_deref() != Some("miss")
        || !matches!(method, "remux" | "transcode")
    {
        return None;
    }
    Some((event.file_id?, method))
}

fn join_session_truth(event: &mut PlaybackEvent, info: &crate::transcode::SessionInfo) {
    event.file_id = Some(info.file_id);
    event.encoder = Some(info.encoder.to_owned());
    event.height = Some(info.target_height);
    event.speed_recent = info.recent_speed;
    event.ahead_seconds = info.ahead_seconds;
    event.suspended = Some(info.suspended);
    event.hold_reason = info.hold_reason.map(|reason| match reason {
        crate::transcode::AheadHoldReason::Demand => "demand".to_owned(),
        crate::transcode::AheadHoldReason::Time => "time".to_owned(),
        crate::transcode::AheadHoldReason::Bytes => "bytes".to_owned(),
        crate::transcode::AheadHoldReason::Global => "global".to_owned(),
    });
    event.delivered_bps = info.delivered_bps;
    event.readrate = Some(info.readrate);
    let mut extra = event
        .extra
        .as_deref()
        .and_then(|value| serde_json::from_str::<serde_json::Value>(value).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    let mut server = serde_json::json!({
        "recent_speed": info.recent_speed,
        "ahead_seconds": info.ahead_seconds,
        "ahead_bytes": info.ahead_bytes,
        "suspended": info.suspended,
        "hold_reason": info.hold_reason,
        "delivered_bps": info.delivered_bps,
        "delivered_idle_ms": info.delivered_idle_ms,
        "readrate": info.readrate,
        "suspend_count": info.suspend_count,
        "progress_idle_ms": info.progress_idle_ms,
        "producer_state": info.producer_state,
        "producer_exit_success": info.producer_exit_success,
        "producer_exit_code": info.producer_exit_code,
        "producer_exit_signal": info.producer_exit_signal,
        "producer_exit_idle_ms": info.producer_exit_idle_ms,
        "producer_attempt": info.producer_attempt,
        "playlist_ready": info.playlist_ready,
        "published_segment": info.published_segment,
        "published_end_ms": info.published_end_ms,
        "budget_anchor_sequence": info.budget_anchor_sequence,
        "demand_observation_age_ms": info.demand_observation_age_ms,
        "next_media_sequence": info.next_media_sequence,
        "fetched_end_ms": info.fetched_end_ms,
        "fetched_segment": info.fetched_segment,
        "pending_fetched_segment": info.pending_fetched_segment,
        "first_retained_segment": info.first_retained_segment,
        "playlist_shape": info.playlist_shape,
        "last_request": info.last_request,
        "lease_mode": info.lease_mode,
        "lease_state": info.lease_state,
        "lease_timeout_ms": info.lease_timeout_ms,
        "control_demand": info.control_demand,
        "reported_position_ms": info.reported_position_ms,
        "client_runway_ms": info.client_runway_ms,
        "render_state": info.render_state,
        "production_policy": info.production_policy,
        "production_ahead_seconds": info.production_ahead_seconds,
        "production_target_seconds": info.production_target_seconds,
        "producer_control": info.producer_control,
        "last_request_idle_ms": i64::try_from(info.idle_seconds)
            .unwrap_or(i64::MAX)
            .saturating_mul(1_000)
    });
    let server_fields = server.as_object_mut().expect("server telemetry object");
    for (key, value) in [
        ("produced_end_ms", serde_json::json!(info.produced_end_ms)),
        (
            "budget_anchor_sequence",
            serde_json::json!(info.budget_anchor_sequence),
        ),
        (
            "demand_observation_age_ms",
            serde_json::json!(info.demand_observation_age_ms),
        ),
        ("served_end_ms", serde_json::json!(info.served_end_ms)),
        ("staged_bytes", serde_json::json!(info.staged_bytes)),
        (
            "playlist_target_ms",
            serde_json::json!(info.playlist_target_ms),
        ),
        ("served_revision", serde_json::json!(info.served_revision)),
        (
            "rate_estimate_source",
            serde_json::json!(info.rate_estimate_source),
        ),
        ("advertised_bytes", serde_json::json!(info.advertised_bytes)),
        ("grace_bytes", serde_json::json!(info.grace_bytes)),
        ("reserved_bytes", serde_json::json!(info.reserved_bytes)),
        ("live_bytes", serde_json::json!(info.live_bytes)),
    ] {
        server_fields.insert(key.to_owned(), value);
    }
    extra.insert("server".to_owned(), server);
    event.extra = Some(serde_json::Value::Object(extra).to_string());
}

fn emit_client_playback_event(
    store: Arc<dyn Store>,
    mut event: PlaybackEvent,
    info: Option<&crate::transcode::SessionInfo>,
    network: Option<crate::telemetry::NetworkIdentity>,
    client: Option<&'static str>,
) {
    normalize_client_marker_prewarm(&mut event);
    if let Some(info) = info {
        join_session_truth(&mut event, info);
    }
    event.session_id = event
        .session_id
        .as_deref()
        .map(crate::transcode::session_log_id);
    crate::telemetry::emit_with_network(store, event, network, client);
}

/// Put the create's attempt id in the beacon's `attempt` column, where the
/// Starts view joins on it. The player's own per-page counter (`a1`, `a2`, …)
/// names an attempt only within one page and so cannot tell two devices
/// apart; it moves to `extra.client_attempt` rather than being lost.
fn carry_create_attempt(event: &mut PlaybackEvent, attempt: &str) {
    let mut extra = event
        .extra
        .as_deref()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .and_then(|value| match value {
            serde_json::Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();
    if let Some(client) = event.attempt.take() {
        extra.insert("client_attempt".to_owned(), client.into());
    }
    event.attempt = Some(attempt.chars().take(64).collect());
    event.extra = Some(serde_json::Value::Object(extra).to_string());
}

fn normalize_client_marker_prewarm(event: &mut PlaybackEvent) {
    // A client can report that it attempted a marker skip, but only VOD's
    // production ledger can prove that prewarm produced the landed range.
    // Keep this normalization at the final client-telemetry boundary as well
    // as in the payload conversion below so no caller can manufacture a hit.
    if event.event == "marker_prewarm" {
        event.detail = Some("miss".to_owned());
    }
}

fn client_playback_event(ev: &ClientLog, user_id: i64) -> PlaybackEvent {
    fn clipped(value: &Option<String>, limit: usize) -> Option<String> {
        let value = value.as_deref()?.trim();
        if value.is_empty() {
            return None;
        }
        match value.char_indices().nth(limit) {
            Some((index, _)) => Some(value[..index].to_owned()),
            None => Some(value.to_owned()),
        }
    }
    fn control_context(value: &ClientControlSnapshot) -> Option<serde_json::Value> {
        const MAX_MEDIA_MS: i64 = 366 * 24 * 60 * 60 * 1_000;
        const MAX_DOWNLOAD_BPS: u64 = 10_000_000_000_000;
        let mut context = serde_json::Map::new();
        if let Some(generation) = clipped(&value.generation, 64)
            .filter(|generation| uuid::Uuid::parse_str(generation).is_ok())
        {
            let hash = crate::transcode::session_log_id(&generation);
            context.insert(
                "generation".to_owned(),
                format!("g-{}", hash.trim_start_matches("s-")).into(),
            );
        }
        for (key, number) in [
            (
                "control_epoch",
                value.control_epoch.filter(|number| *number > 0),
            ),
            ("sequence", value.sequence.filter(|number| *number > 0)),
        ] {
            if let Some(number) = number {
                context.insert(key.to_owned(), number.into());
            }
        }
        if let Some(demand) = clipped(&value.demand, 16)
            .filter(|demand| matches!(demand.as_str(), "active" | "hold" | "end"))
        {
            context.insert("demand".to_owned(), demand.into());
        }
        if let Some(render) = clipped(&value.render_state, 16).filter(|render| {
            matches!(
                render.as_str(),
                "starting" | "rendering" | "waiting" | "stalled" | "seeking" | "ended" | "failed"
            )
        }) {
            context.insert("render_state".to_owned(), render.into());
        }
        let position = value
            .position_ms
            .filter(|number| (0..=MAX_MEDIA_MS).contains(number));
        if let Some(number) = position {
            context.insert("position_ms".to_owned(), number.into());
        }
        if let Some(number) = value.buffered_through_ms.filter(|number| {
            (0..=MAX_MEDIA_MS).contains(number)
                && position.is_none_or(|position| *number >= position)
        }) {
            context.insert("buffered_through_ms".to_owned(), number.into());
        }
        if let Some(number) = value
            .observed_download_bps
            .filter(|number| *number <= MAX_DOWNLOAD_BPS)
        {
            context.insert("observed_download_bps".to_owned(), number.into());
        }
        if let Some(value) = value.observation.as_ref() {
            let mut observation = serde_json::Map::new();
            if let Some(number) = value
                .dropped_frames
                .filter(|number| *number <= 1_000_000_000)
            {
                observation.insert("dropped_frames".to_owned(), number.into());
            }
            if let Some(state) = clipped(&value.decoder_state, 16).filter(|state| {
                matches!(state.as_str(), "unknown" | "ready" | "starved" | "failed")
            }) {
                observation.insert("decoder_state".to_owned(), state.into());
            }
            let error_code = clipped(&value.error_code, 16).filter(|code| {
                matches!(
                    code.as_str(),
                    "network" | "manifest" | "media" | "decoder" | "drm" | "unknown"
                )
            });
            if let Some(code) = error_code {
                observation.insert("error_code".to_owned(), code.into());
                if let Some(detail) = clipped(&value.error_detail, 120).filter(|detail| {
                    !detail
                        .bytes()
                        .any(|byte| matches!(byte, b'\r' | b'\n' | b'\0'))
                }) {
                    observation.insert("error_detail".to_owned(), detail.into());
                }
            }
            if !observation.is_empty() {
                context.insert("observation".to_owned(), observation.into());
            }
        }
        (!context.is_empty()).then_some(serde_json::Value::Object(context))
    }
    let mut extra = serde_json::Map::new();
    if ev.event == "frame_drop" {
        if let Some(incident) = ev.frame_drop.as_ref().and_then(|value| value.value()) {
            extra.insert("frame_drop".to_owned(), incident);
        }
    }
    if let Some(record) = ev.transport.as_ref().filter(|record| {
        record.command_id.len() <= 64
            && !record.command_id.is_empty()
            && record
                .command_id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            && matches!(record.action.as_str(), "play" | "pause")
            && matches!(
                record.origin.as_str(),
                "viewer_control"
                    | "viewer_keyboard"
                    | "media_session"
                    | "internal"
                    | "native_unknown"
            )
            && record.reason.len() <= 64
            && record
                .reason
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
    }) {
        extra.insert("transport".to_owned(), serde_json::json!({
            "command_id": record.command_id, "action": record.action,
            "origin": record.origin, "reason": record.reason,
            "intent_generation": record.intent_generation,
            "position_ms": record.position_ms.filter(|value| *value >= 0 && *value <= 31_622_400_000),
            "desired_before": record.desired_before, "desired_after": record.desired_after,
            "media_paused": record.media_paused, "media_ended": record.media_ended,
            "client_timestamp_ms": record.client_timestamp_ms.filter(|value| *value >= 0),
            "server_receipt_timestamp_ms": crate::media_sessions::unix_ms(),
        }));
    }

    for (key, value) in [
        ("message", clipped(&Some(ev.message.clone()), 200)),
        ("title", clipped(&ev.title, 120)),
        ("vcodec", clipped(&ev.vcodec, 16)),
        ("src", clipped(&ev.src, 160)),
    ] {
        if let Some(value) = value {
            extra.insert(key.to_owned(), value.into());
        }
    }
    if let Some(code) = ev.code {
        extra.insert("code".into(), code.into());
    }
    if let Some(value) = ev.decode_hw {
        extra.insert("decode_hw".into(), value.into());
    }
    if let Some(value) = ev.decode_supported {
        extra.insert("decode_supported".into(), value.into());
    }
    if let Some(value) = ev.decode_power_efficient {
        extra.insert("decode_power_efficient".into(), value.into());
    }
    if let Some(value) = ev.decode_smooth {
        extra.insert("decode_smooth".into(), value.into());
    }
    // The durable half of the rejection report. `PlaybackEventsQuery` filters
    // on `since`/`event`/`limit` only, so reading these back is `jq` over the
    // event's `extra` until someone needs more — which is the right trade for
    // three fields that appear on one event type.
    if let Some(range) = clipped(&ev.delivered_range, 16) {
        extra.insert("delivered_range".into(), range.into());
    }
    if let Some(profile) = ev.delivered_dv_profile.filter(|p| *p > 0) {
        extra.insert("delivered_dv_profile".into(), profile.into());
    }
    if let Some(declared) = printable_declared_dv_profiles(ev.declared_dv_profiles.as_deref()) {
        extra.insert("declared_dv_profiles".into(), declared.into());
    }
    if let Some(mismatch) =
        client_caps_mismatch(ev.delivered_dv_profile, ev.declared_dv_profiles.as_deref())
    {
        extra.insert("caps_mismatch".into(), mismatch.into());
    }
    let snapshot = ev.snapshot.as_ref();
    let server = snapshot.and_then(|snapshot| snapshot.server.as_ref());
    if let Some(snapshot) = snapshot {
        let finite = |value: Option<f64>| value.filter(|value| value.is_finite() && *value >= 0.0);
        let mut client = serde_json::Map::new();
        for (key, value) in [
            ("position_ms", snapshot.position_ms),
            ("media_requests", snapshot.media_requests),
            ("bytes_transferred", snapshot.bytes_transferred),
            ("access_stalls", snapshot.access_stalls),
        ] {
            if let Some(value) = value.filter(|value| *value >= 0) {
                client.insert(key.to_owned(), value.into());
            }
        }
        for (key, value) in [
            ("runway", finite(snapshot.runway)),
            ("downloaded_duration", finite(snapshot.downloaded_duration)),
            ("transfer_duration", finite(snapshot.transfer_duration)),
            (
                "observed_bitrate_bps",
                finite(snapshot.observed_bitrate_bps),
            ),
            (
                "indicated_bitrate_bps",
                finite(snapshot.indicated_bitrate_bps),
            ),
        ] {
            if let Some(value) = value {
                client.insert(key.to_owned(), value.into());
            }
        }
        for (key, value) in [
            (
                "time_control_status",
                clipped(&snapshot.time_control_status, 48),
            ),
            ("waiting_reason", clipped(&snapshot.waiting_reason, 80)),
        ] {
            if let Some(value) = value {
                client.insert(key.to_owned(), value.into());
            }
        }
        for (key, value) in [
            ("playback_buffer_empty", snapshot.playback_buffer_empty),
            (
                "playback_likely_to_keep_up",
                snapshot.playback_likely_to_keep_up,
            ),
            ("playback_buffer_full", snapshot.playback_buffer_full),
        ] {
            if let Some(value) = value {
                client.insert(key.to_owned(), value.into());
            }
        }
        if let Some(server) = server {
            let mut status = serde_json::Map::new();
            for (key, value) in [
                ("observed_age_ms", server.observed_age_ms),
                ("ahead_seconds", server.ahead_seconds),
                ("ahead_bytes", server.ahead_bytes),
                ("delivered_bps", server.delivered_bps),
                ("delivered_idle_ms", server.delivered_idle_ms),
                ("suspend_count", server.suspend_count),
                ("progress_idle_ms", server.progress_idle_ms),
                ("published_end_ms", server.published_end_ms),
                ("produced_end_ms", server.produced_end_ms),
                ("playlist_target_ms", server.playlist_target_ms),
                (
                    "demand_observation_age_ms",
                    server.demand_observation_age_ms,
                ),
                ("fetched_end_ms", server.fetched_end_ms),
                ("fetched_segment", server.fetched_segment),
                ("first_retained_segment", server.first_retained_segment),
                ("last_request_idle_ms", server.last_request_idle_ms),
            ] {
                if let Some(value) = value.filter(|value| *value >= 0) {
                    status.insert(key.to_owned(), value.into());
                }
            }
            if let Some(sequence) = server.budget_anchor_sequence {
                status.insert("budget_anchor_sequence".to_owned(), sequence.into());
            }
            for (key, value) in [
                ("recent_speed", server.recent_speed),
                ("readrate", server.readrate),
            ] {
                if let Some(value) = value.filter(|value| value.is_finite() && *value >= 0.0) {
                    status.insert(key.to_owned(), value.into());
                }
            }
            if let Some(value) = server.suspended {
                status.insert("suspended".to_owned(), value.into());
            }
            for (key, value) in [
                ("hold_reason", clipped(&server.hold_reason, 16)),
                ("playlist_shape", clipped(&server.playlist_shape, 16)),
                ("last_request", clipped(&server.last_request, 24)),
            ] {
                if let Some(value) = value {
                    status.insert(key.to_owned(), value.into());
                }
            }
            if !status.is_empty() {
                client.insert("server".to_owned(), status.into());
            }
        }
        if !client.is_empty() {
            extra.insert("client".to_owned(), client.into());
        }
    }
    if let Some(control) = ev.control.as_ref().and_then(control_context) {
        extra.insert("control_accepted_client".to_owned(), control);
    }
    if let Some(control) = ev.control_trigger.as_ref().and_then(control_context) {
        extra.insert("control_trigger_client".to_owned(), control);
    }
    let runway = ev
        .runway
        .or_else(|| snapshot.and_then(|snapshot| snapshot.runway));
    let bandwidth = ev.bandwidth.or_else(|| {
        snapshot
            .and_then(|snapshot| snapshot.observed_bitrate_bps)
            .filter(|value| value.is_finite() && *value > 0.0)
            .map(|value| (value / 1_000.0).round().min(i64::MAX as f64) as i64)
    });
    let mut event = PlaybackEvent {
        at_unix_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
            .unwrap_or(0),
        user_id: Some(user_id),
        session_id: clipped(&ev.session_id, 80),
        file_id: ev.file_id,
        event: clipped(&Some(ev.event.clone()), 40).unwrap_or_else(|| "event".to_owned()),
        level: clipped(&Some(ev.level.clone()), 16),
        method: clipped(&ev.method, 16),
        encoder: clipped(&ev.encoder, 32),
        height: ev.height.filter(|value| *value > 0),
        ms: ev.ms.filter(|value| *value >= 0),
        runway_ds: runway
            .filter(|value| value.is_finite() && *value >= 0.0)
            .map(|value| (value * 10.0).round().min(i64::MAX as f64) as i64),
        bandwidth_kbps: bandwidth.filter(|value| *value > 0),
        speed_recent: server
            .and_then(|server| server.recent_speed)
            .filter(|value| value.is_finite() && *value >= 0.0),
        ahead_seconds: server
            .and_then(|server| server.ahead_seconds)
            .filter(|value| *value >= 0),
        suspended: server.and_then(|server| server.suspended),
        hold_reason: server.and_then(|server| clipped(&server.hold_reason, 16)),
        delivered_bps: server
            .and_then(|server| server.delivered_bps)
            .filter(|value| *value >= 0),
        readrate: server
            .and_then(|server| server.readrate)
            .filter(|value| value.is_finite() && *value >= 0.0),
        detail: clipped(&ev.detail, 200),
        attempt: clipped(&ev.attempt, 24),
        reason: clipped(&ev.reason, 24),
        ua: clipped(&ev.ua, 24),
        extra: (!extra.is_empty()).then(|| serde_json::Value::Object(extra).to_string()),
        ..PlaybackEvent::default()
    };
    normalize_client_marker_prewarm(&mut event);
    event
}

/// One client report as a log line.
///
/// Pure, and separate from the handler for the reason every other pure
/// decision in this codebase is: the thing worth checking here is the *naming*
/// of the measurements, and naming mistakes read perfectly and produce wrong
/// data. This one printed every event's `ms` as `ttff_ms` — so a stall's
/// duration entered the start-time series, and a grep that looked exactly
/// right returned numbers that were part start and part stall.
fn client_log_line(ev: &ClientLog, suppressed: u64) -> String {
    /// Trim and cap one field so a client can't spam oversized log lines.
    fn clip(s: &str, n: usize) -> String {
        let s = s.trim();
        match s.char_indices().nth(n) {
            Some((i, _)) => format!("{}…", &s[..i]),
            None => s.to_owned(),
        }
    }
    fn field(v: &Option<String>, n: usize) -> Option<String> {
        v.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| clip(s, n))
    }
    /// The same, minus anything that would end this line and start another.
    ///
    /// A newline inside a client-supplied field is how one log line becomes two
    /// forged ones, and an operator reading the ring has no way to tell. The
    /// older fields on this line predate the concern and are a separate sweep;
    /// the ones added here do not get to inherit it.
    fn one_line_field(v: &Option<String>, n: usize) -> Option<String> {
        v.as_deref()
            .map(|value| {
                value
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect::<String>()
            })
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| clip(s, n))
    }

    let event = {
        let e = clip(&ev.event, 40);
        if e.is_empty() {
            "event".to_owned()
        } else {
            e
        }
    };
    let mut line = match field(&ev.ua, 24) {
        Some(ua) => format!("client[{ua}] {event}"),
        None => format!("client {event}"),
    };
    if let Some(m) = field(&ev.method, 16) {
        line.push_str(&format!(" method={m}"));
    }
    if let Some(v) = field(&ev.vcodec, 16) {
        line.push_str(&format!(" vcodec={v}"));
    }
    if let Some(c) = ev.code {
        line.push_str(&format!(" code={c}"));
    }
    if let Some(h) = ev.height.filter(|h| *h > 0) {
        line.push_str(&format!(" height={h}"));
    }
    if let Some(e) = field(&ev.encoder, 32) {
        line.push_str(&format!(" encoder={e}"));
    }
    // What the stream was, before what went wrong with it. A rejection line
    // that names the delivered profile and the declared set beside each other
    // is readable without opening the create response it came from.
    if let Some(range) = one_line_field(&ev.delivered_range, 16) {
        line.push_str(&format!(" delivered_range={range}"));
    }
    if let Some(profile) = ev.delivered_dv_profile.filter(|p| *p > 0) {
        line.push_str(&format!(" delivered_dv_profile={profile}"));
    }
    if let Some(declared) = printable_declared_dv_profiles(ev.declared_dv_profiles.as_deref()) {
        line.push_str(&format!(" declared_dv_profiles={declared}"));
    }
    if client_caps_mismatch(ev.delivered_dv_profile, ev.declared_dv_profiles.as_deref())
        == Some(true)
        && DELIVERY_FAILURE_EVENTS.contains(&ev.event.as_str())
    {
        line.push_str(" caps_mismatch=true");
    }
    // Printed before the message so it sits with the other facts about the
    // client rather than in the trailing measurements: it describes the
    // machine, not this event.
    if let Some(hw) = ev.decode_hw {
        line.push_str(if hw { " decode=hw" } else { " decode=SOFTWARE" });
        if ev.decode_smooth == Some(false) {
            line.push_str("/not-smooth");
        }
    }
    for (name, value) in [
        ("decode_supported_prediction", ev.decode_supported),
        ("decode_smooth_prediction", ev.decode_smooth),
        (
            "decode_power_efficient_prediction",
            ev.decode_power_efficient,
        ),
    ] {
        if let Some(value) = value {
            line.push_str(&format!(" {name}={value}"));
        }
    }
    let msg = clip(&ev.message, 200);
    if !msg.is_empty() {
        line.push_str(&format!(": {msg}"));
    }
    // The measurements, in a fixed order so a grep over the log ring produces
    // a column-alignable series rather than prose.
    //
    // `ms` is named for what the EVENT measured, not for the field it arrived
    // in. It used to be printed as `ttff_ms=` on every event that carried one,
    // which meant a stall's *duration* was logged as a time-to-first-frame —
    // so `grep ttff_ms` returned a distribution that was part start times and
    // part stall lengths, and the tail of it was entirely stalls. That is the
    // one number M0 exists to produce, and it was wrong in the direction that
    // makes the system look worse than it is.
    if let Some(ms) = ev.ms.filter(|v| *v >= 0) {
        let name = match ev.event.as_str() {
            "ttff" => "ttff_ms",
            "stall" => "stall_ms",
            _ => "ms",
        };
        line.push_str(&format!(" {name}={ms}"));
    }
    let snapshot = ev.snapshot.as_ref();
    let runway = ev
        .runway
        .or_else(|| snapshot.and_then(|snapshot| snapshot.runway));
    let bandwidth = ev.bandwidth.or_else(|| {
        snapshot
            .and_then(|snapshot| snapshot.observed_bitrate_bps)
            .filter(|value| value.is_finite() && *value > 0.0)
            .map(|value| (value / 1_000.0).round().min(i64::MAX as f64) as i64)
    });
    if let Some(r) = runway.filter(|v| v.is_finite() && *v >= 0.0) {
        line.push_str(&format!(" runway={r:.1}s"));
    }
    if let Some(position) = ev.position.filter(|v| v.is_finite() && *v >= 0.0) {
        line.push_str(&format!(" position={position:.2}s"));
    }
    // Digits, dots, dashes and commas only: the ranges a media element can
    // report, never free text from the page.
    if let Some(buffered) = ev.buffered.as_deref().filter(|ranges| {
        !ranges.is_empty()
            && ranges.len() <= 128
            && ranges
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'-' | b','))
    }) {
        line.push_str(&format!(" buffered={buffered}"));
    }
    if let Some(b) = bandwidth.filter(|v| *v > 0) {
        line.push_str(&format!(" bw={b}kbps"));
    }
    if let Some(t) = field(&ev.title, 120) {
        line.push_str(&format!(" — {t}"));
    }
    if let Some(id) = ev.file_id {
        line.push_str(&format!(" file={id}"));
    }
    if let Some(s) = one_line_field(&ev.src, 160) {
        line.push_str(&format!(" src={s}"));
    }
    if let Some(source_line) = ev.line {
        line.push_str(&format!(" line={source_line}"));
    }
    if let Some(source_col) = ev.col {
        line.push_str(&format!(" col={source_col}"));
    }
    if let Some(stack) = one_line_field(&ev.stack, 2_048) {
        line.push_str(&format!(" stack={stack}"));
    }
    if let Some(d) = field(&ev.detail, 200) {
        line.push_str(&format!(" [{d}]"));
    }
    if let Some(trace) = one_line_field(&ev.seek_trace, 640) {
        line.push_str(&format!(" seek_trace={trace}"));
    }
    // Attempt identity last: it's what you group by when reading back, and
    // putting it at the end keeps the front of every line comparable.
    match (field(&ev.attempt, 24), field(&ev.reason, 24)) {
        (Some(a), Some(r)) => line.push_str(&format!(" attempt={a}/{r}")),
        (Some(a), None) => line.push_str(&format!(" attempt={a}")),
        (None, Some(r)) => line.push_str(&format!(" reason={r}")),
        (None, None) => {}
    }
    if suppressed > 0 {
        line.push_str(&format!(" (+{suppressed} suppressed)"));
    }
    line
}

/// Whether the profile the server handed this client is one the client's own
/// capabilities document enumerated.
///
/// `None` when either side said nothing: a stripped stream carries no profile
/// to compare, and a build that sends no `dvprofile` has made no claim to
/// contradict. Only a real disagreement is worth a field, because a field
/// present on every line is a field nobody reads.
///
/// A non-positive profile is *nothing said*, not profile zero. There is no
/// Dolby Vision profile 0, and a client that defaults an integer field rather
/// than omitting it would otherwise turn every one of its rejections into
/// `caps_mismatch=true` with no delivered profile printed beside it — a
/// fleet-wide server fault that is not happening, which is this field's own
/// failure mode pointing the other way. The two print sites already apply the
/// same `> 0` test.
///
/// Recomputed here rather than believed from the client: the client is the
/// party being exonerated.
fn client_caps_mismatch(delivered: Option<i64>, declared: Option<&str>) -> Option<bool> {
    let delivered = delivered.filter(|profile| *profile > 0)?;
    let declared: Vec<i64> = printable_declared_dv_profiles(declared)?
        .split(',')
        .filter_map(|part| part.trim().parse::<i64>().ok())
        .collect();
    (!declared.is_empty()).then(|| !declared.contains(&delivered))
}

/// How wide a declared set may be — for the verdict and for the printed line,
/// which is the point of it being one function.
///
/// Six one- or two-digit profiles and their separators fit with room to spare.
const DECLARED_DV_PROFILES_MAX: usize = 32;

/// The declared set as the log line will show it, or `None` when it cannot be
/// shown honestly.
///
/// The two used to disagree: the line clipped at 32 characters and the verdict
/// parsed the whole string, so a set longer than that with its matching
/// profile in the tail printed `declared_dv_profiles=9,9,9,9,…` and no
/// `caps_mismatch` — or, one profile the other way, a mismatch the visible set
/// contradicts. Either way the operator reads a verdict they cannot check
/// against the evidence beside it, which is the one thing this line exists to
/// let them do.
///
/// Over-long is refused rather than truncated, for the same reason: a verdict
/// computed from a prefix is a verdict about a set nobody sent.
fn printable_declared_dv_profiles(declared: Option<&str>) -> Option<String> {
    let cleaned: String = declared?.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    (!cleaned.is_empty() && cleaned.len() <= DECLARED_DV_PROFILES_MAX).then(|| cleaned.to_owned())
}

/// The `ClientLog::event` tags that report a delivery the client could not
/// use.
///
/// `caps_mismatch` names a *server* defect, and `playbackContext()` is spread
/// by sixteen beacons — so without this the field rides `ttff` and `stall`
/// lines, and `grep caps_mismatch` over an operator's log returns successful
/// playbacks. The three facts still ride everything, because they are facts
/// about the delivery whatever became of it; only the accusation is scoped.
const DELIVERY_FAILURE_EVENTS: [&str; 3] = ["stream_rejected", "playback_failed", "hls_fatal"];

#[derive(Serialize)]
pub struct SettingsDto {
    /// Replicated logical name shared by every voter.
    pub server_name: String,
    /// Always-compiled Library channels. Readiness is advisory and never
    /// vetoes this explicit runtime choice.
    pub jellyfin_compatibility_enabled: bool,
    pub library_channels_enabled: bool,
    pub library_channel_subject_matching_enabled: bool,
    /// Always-compiled HDHomeRun integration. The switch is runtime-only and
    /// remains off until the separate readiness endpoint is green.
    pub live_tv_enabled: bool,
    pub live_tv_device_ipv4: String,
    pub live_tv_owner_node_id: String,
    pub live_tv_max_sessions: u8,
    pub live_tv_output_height: u16,
    pub live_tv_max_output_height: u16,
    pub live_tv_deinterlace_output: String,
    pub live_tv_config_generation: i64,
    /// Legacy owner-handoff barrier from the single-owner model #537
    /// replaced. Nothing sets or reads it any more; it is always `""` / `0`
    /// and stays in the response only because older clients decode it.
    pub live_tv_transition_from_owner_node_id: String,
    pub live_tv_transition_drain_before: i64,
    pub live_tv_guide_source: String,
    pub live_tv_xmltv_url: String,
    pub live_tv_guide_hours: u16,
    pub dvr_enabled: bool,
    pub dvr_root: String,
    pub dvr_free_floor_gb: i64,
    pub dvr_tuner_reserve: u8,
    pub dvr_pad_start_s: i64,
    pub dvr_pad_end_s: i64,
    pub dvr_reminder_lead_s: i64,
    pub dvr_webhook_url: String,
    pub tmdb_configured: bool,
    /// The stored TMDB key itself. This endpoint is admin-only and the key is
    /// low-sensitivity (read-only metadata), so the admin who set it can see
    /// and copy it back — the web UI masks it until clicked. Empty when unset.
    pub tmdb_api_key: String,
    pub omdb_configured: bool,
    /// The stored OMDb key (Rotten Tomatoes / Metacritic / IMDb ratings). Same
    /// admin-only, mask-until-clicked treatment as the TMDB key.
    pub omdb_api_key: String,
    /// Trakt app credentials (the admin's own API app), same treatment.
    pub trakt_configured: bool,
    pub trakt_client_id: String,
    pub trakt_client_secret: String,
    /// Where Curator lives, and the key plurxd reads its calendar with — the
    /// coming-soon rail (plan §11.2). Server-side only: plurxd proxies the
    /// call, so this key never reaches a browser. Same admin-only,
    /// mask-until-clicked treatment as the others.
    pub monarr_configured: bool,
    pub monarr_url: String,
    pub monarr_api_key: String,
    /// Push watch state to monarr. Off by default, and separate from the
    /// pair above on purpose: reading Curator's calendar and sending it your
    /// household's viewing history are very different consents.
    pub monarr_watched_sync: bool,
    /// Playback language defaults (docs/FEATURES.md §7): ISO 639 codes and the
    /// subtitle mode "auto" | "always" | "off".
    pub default_audio_lang: String,
    pub default_sub_lang: String,
    pub sub_mode: String,
    /// How fast a remux may be delivered, as a multiple of real time. "0" means
    /// unpaced — which lets a single stream take the whole link.
    pub stream_readrate: String,
    /// Requested N1 rate control. JSON `null` means the operator has not
    /// chosen a mode, so each encoder family's code default applies; an
    /// explicit `"bitrate"` is an override that survives a family default
    /// flip. Reporting the unset pair as `"bitrate"` made every client that
    /// wrote back what it read pin the cluster to an explicit bitrate, which
    /// left a per-family default flip inert. The production-effective value
    /// may still be VBR when a family refuses quality mode; `/system`
    /// capabilities and boot logs carry that validation result.
    pub transcode_rate_mode: Option<String>,
    /// Content-aware encoding is always on; kept as constant `true` for
    /// clients that still read it. Its advisory scorer applicability follows.
    pub content_aware_encoding: bool,
    pub content_encoding_scorer_ready: Option<bool>,
    pub content_encoding_applicability: serde_json::Value,
    pub vod_reorder_frames: u8,
    /// `None` means use the validated family-tuned default.
    pub transcode_quality: Option<u8>,
    /// What an unset `transcode_rate_mode` resolves to on this node: the code
    /// default of the encoder family this node's preference selects. Display
    /// only — never write it back as a request.
    pub transcode_rate_mode_default: String,
    /// The family (`software`, `qsv`, ...) `transcode_rate_mode_default` and
    /// `transcode_quality_default` describe.
    pub transcode_rate_mode_default_encoder: String,
    /// The family-tuned quality an unset `transcode_quality` resolves to.
    pub transcode_quality_default: u8,
    /// How an HLS session (transcode or copy-video) is paced: the multiple of
    /// real time it settles at, how many seconds it may deliver flat-out first
    /// (that burst IS the viewer's opening buffer), and how far ahead of the
    /// playhead it may write before being suspended.
    pub hls_readrate: String,
    pub hls_burst_secs: String,
    pub hls_ahead_max_secs: String,
    /// The ahead-window's other two bounds, in bytes: one session's share and
    /// the ceiling across all of them. Safety limits rather than tuning knobs
    /// — they have no dropdown, because the answer is "big enough that you
    /// never meet it, small enough that a runaway stream cannot fill the
    /// disk" and that is a property of the disk, not a preference.
    pub hls_ahead_max_bytes: String,
    pub hls_scratch_max_bytes: String,
    /// Deprecated compatibility field. This binary always serves rolling HLS
    /// as typeless/sliding; retained settings only describe legacy peers.
    pub hls_typeless_sliding: bool,
    /// VOD availability kill switch. On by default; turning it off refuses
    /// HLS session creation and never restores the removed live presentation.
    pub vod_presentation: bool,
    /// Temporary growing-HLS fallback for typed VOD prerequisite failures.
    /// On by default while the recovery feature is compiled in.
    pub vod_live_recovery: bool,
    /// Additive playback-control v1 advertisement. On by default now that all
    /// clients ship reporters and prepared-switch adapters; explicit off is
    /// retained as an operator override.
    pub playback_control_protocol_v1: bool,
    /// Prime the unpublished successor offered by prepared quality handoff.
    /// On by default and applied to the next eligible selection change.
    pub prepared_quality_handoff: bool,
    /// Direct operator authorization for one-shot automatic decoder recovery.
    /// Off by default; applies immediately and is never overridden by the
    /// advisory qualification/readiness fields below.
    pub automatic_decoder_recovery: bool,
    pub macos_video_processing_enabled: bool,
    pub macos_hevc_output_enabled: bool,
    pub macos_video_processing: serde_json::Value,
    pub linux_dolby_processing: serde_json::Value,
    /// Whether an operator has asked this node for the health-qualified
    /// artifact identity. What the node actually does with the request is
    /// `decoder_health_qualification`, below — the two are separate fields
    /// because they are separate facts, and a surface that showed only the
    /// request would tell an operator their node is enforcing something it is
    /// not.
    pub decoder_health_qualified_artifacts: bool,
    /// Explicit operator override, applied to new copy starts.
    pub hevc_unverified_copy: bool,
    /// What this node measured about itself, and the identity it therefore
    /// plans into. Read-only.
    pub decoder_health_qualification: DecoderHealthQualification,
    /// Serve PGS subtitle tracks through the authenticated `pgs-v1` overlay.
    /// Off by default. Was `PLURX_PGS_OVERLAY`, which decided which subtitle
    /// tracks a client is offered from a compose file.
    pub pgs_overlay: bool,
    /// Convert Dolby Vision Profile 7 to 8.1 rather than delivering HDR10.
    /// On by default; this was `PLURX_DV_CONVERT`.
    pub dolby_vision_convert: bool,
    /// Requested preferences, default off; neither reports effective processing.
    pub dolby_vision_hdr_processing: bool,
    pub dolby_vision_display_target: bool,
    pub dolby_vision_fel_reencode: bool,
    /// F+ curves per client platform, default off (Developer).
    pub dolby_vision_refit_web: bool,
    pub dolby_vision_refit_apple: bool,
    pub dolby_vision_refit_android: bool,
    pub dolby_vision_refit_linux: bool,
    /// Node-wide byte budget for un-admitted VOD working sets. Empty = the
    /// built-in default. Never zero — "no working set" is not a configuration
    /// this accepts (M3 handoff §6).
    pub vod_working_set_bytes: String,
    /// Server ceiling on one blocking VOD segment fetch, seconds.
    pub vod_block_budget_secs: String,
    /// Producer watchdog from first blocked demand to bytes or typed failure.
    pub vod_materialize_budget_secs: String,
    /// Node-wide ceiling on blocked VOD segment GETs. Each one holds a
    /// response open and a retention pin, so this is what bounds the parked
    /// work a seek storm can create. Blank means the built-in default.
    pub vod_blocked_get_cap: String,
    /// How often fragment-index discovery looks for new files, in minutes.
    /// Defaults to 15. Pausing analysis is Activity's group pause.
    pub vod_index_mins: i64,
    pub bounded_replica_reads: bool,
    pub sharing_enabled: bool,
    /// Durable analysis claim/retry policy. These remain operator-visible and
    /// bounded because slow storage may need more time without permitting an
    /// unsupported source to retry forever.
    pub analysis_max_attempts: i64,
    pub analysis_lease_secs: i64,
    pub analysis_backoff_base_secs: i64,
    pub analysis_backoff_max_secs: i64,
    /// Forward subtitle materialization span. Absent storage resolves to the
    /// bounded 200-second server default.
    pub subtitle_window_secs: i64,
    /// Let the PGS overlay and burn paths read a track the subtitle-source
    /// store kept instead of the whole source. On by default; off makes both
    /// ignore the store entirely.
    pub subtitle_stored_sources: bool,
    /// Let a store miss join the cluster subtitle-source queue and hydrate a
    /// peer's verified track. The Developer readiness report is advisory.
    pub subtitle_cluster_sources: bool,
    /// Fill uncovered subtitle sources while the analysis pool is idle.
    pub subtitle_backfill: bool,
    /// Make a chapter thumbnail the first time a watch page asks for one.
    /// On by default; off answers the thumbnail route 404 and runs no
    /// ffmpeg. The Developer tab's readiness rows are advisory.
    pub chapter_thumbnails: bool,
    /// Make scrub preview sets while this server is idle, for the picture
    /// shown while a viewer drags the seek bar. On by default.
    pub scrub_previews: bool,
    /// What the subtitle-source store occupies on this node and what its
    /// producer is doing: the footprint its last sweep measured, its cap, the
    /// ride-alongs running now and the verdicts since this process started.
    /// Node-local, like `cache_used_bytes`. Read-only here; the switch above
    /// turns the whole thing off.
    pub subtitle_store: crate::subtitle_source::StoreDiagnostics,
    /// Cluster-wide opt-in for placing new HLS workers on another voter. The
    /// readiness bit reports fleet protocol observations as advisory only.
    pub cluster_media_pool_enabled: bool,
    pub cluster_media_pool_ready: bool,
    /// Opt-in replacement of expired HLS owners. This remains independently
    /// gated after remote placement is enabled so operators can stage rollout.
    pub cluster_session_takeover_enabled: bool,
    /// Whether the cluster clock guard refuses takeover, expiry scans,
    /// membership changes and readiness when clock evidence is unbounded.
    /// Off by default: the guard then only measures and reports. The
    /// Developer readiness rows are advisory and never block this switch.
    pub cluster_clock_guard_enforced: bool,
    /// Show Plex-family clients each cluster node (`cluster.present_nodes`).
    pub cluster_present_nodes: bool,
    /// The one address for the web app (`cluster.public_url`); empty for none.
    pub cluster_public_url: String,
    /// Developer switch: which complete-output preparation a VOD start may
    /// queue — `off` (the default), `copy`, or `copy_and_encoded`.
    pub vod_output_preparation: &'static str,
    /// Rolling retention is always on; kept as constant `true` for clients
    /// that still read it. A playback can opt out with
    /// `CreateOverrides::retain_output`.
    pub vod_rolling_retention: bool,
    /// Server-wide scheduled maintenance, in minutes; 0 is off (the default).
    /// Per-library scan/refresh intervals are on the library, not here.
    pub probe_retry_mins: i64,
    /// The exception to "0 is the default": on by default, because it repairs
    /// artwork the server itself failed to fetch rather than adding a habit
    /// nobody asked for. See `keys::ARTWORK_RETRY_DEFAULT_MINS`.
    pub artwork_retry_mins: i64,
    pub transcode_cleanup_mins: i64,
    /// How often the optional background pre-transcode producer looks for work.
    /// The disk ceiling below is shared by every node-local playback cache;
    /// its unset value is 50 GiB, independently of background production.
    pub cache_produce_mins: i64,
    pub cache_max_gb: i64,
    /// What the cache currently holds on this node, in bytes — the number that
    /// makes the budget above mean something.
    pub cache_used_bytes: i64,
    /// Node-local playback event retention. Default 30 days; 0 is fully off.
    pub telemetry_retain_days: i64,
    /// Network priors, adaptive Auto and display-aware Auto are always on;
    /// kept as constant `true` for clients that still read them.
    pub playback_network_priors: bool,
    pub playback_auto_abr: bool,
    pub playback_display_aware_auto: bool,
    /// Android television same-resolution refresh matching. The Developer
    /// readiness rows explain current observations but never gate this switch.
    pub playback_display_mode_match: bool,
    /// How many sessions may hold a hardware encoder at once
    /// (`transcode.max_hw_sessions`), and how many threads the software pool
    /// may use (`transcode.software_pool_threads`).
    ///
    /// Both were settings the admission path already read and no page ever
    /// showed. The hardware cap is the more consequential of the two: it is
    /// what a start is refused against, and it is also what a predecessor
    /// holds for the length of its drain, so an operator who cannot see it
    /// cannot tell a saturated encoder from a refused one. [`SystemDto`]
    /// carries the same cap beside the count in use, but only over the API —
    /// no page renders that pair today, so this is the only place an operator
    /// meets the number.
    pub transcode_max_hw_sessions: i64,
    pub transcode_software_pool_threads: i64,
    /// Background (maintenance) source readers for each library root; default 2.
    /// One more reader per root is reserved for live demand.
    pub source_readers_per_root: i64,
    /// Per-root overrides keyed by `<library_id>/<uppercase-hex-root-path>`.
    pub source_readers_root_overrides: std::collections::BTreeMap<String, i64>,
    /// Explicit aggregate caps per mapped storage domain. An absent domain is unlimited.
    pub storage_domain_source_readers: std::collections::BTreeMap<String, i64>,
    /// Stored request/provenance, not the defaults resolved by the two legacy
    /// numeric fields. Reading never initializes or rewrites a mode.
    pub transcode_capacity_settings: plurx_core::resource_settings::ResourceSettings,
    /// None means provenance guards cannot be verified. No adaptive typed
    /// write is allowed, while ordinary legacy playback remains available.
    pub transcode_capacity_revision: Option<i64>,
    /// App-managed offline preparation has a separate reservation budget from
    /// the opportunistic playback cache above.
    pub offline_enabled: bool,
    pub offline_max_gb: i64,
    pub offline_max_gb_per_user: i64,
    pub offline_max_rows_per_user: i64,
    /// Scan every library once, ~30s after the server starts.
    pub scan_on_startup: bool,
    /// Permanent Profile 7 conversion keeps the original by default and
    /// admits one sequential-I/O worker cluster-wide unless changed.
    pub dv_disk_keep_original: bool,
    pub dv_disk_convert_parallel: i64,
    /// Portable cluster backup scheduling. An empty destination is the only
    /// off state; readiness remains advisory and never rewrites these values.
    pub backup_destination: String,
    pub backup_schedule_utc: String,
    pub backup_keep: i64,
    /// Is the one-off genre backfill armed? It disarms itself when it reaches
    /// the end of the catalogue, so this reads `false` again afterwards.
    ///
    /// Off by default and opt-in, unlike the artwork retry: it re-hits the
    /// provider once per title because nothing stored can produce a genre
    /// (see migration v13), and an upgrade that started that on its own is
    /// the failure v9 documents.
    pub genre_backfill: bool,
    pub cinema_remote_control: bool,
    pub cinema_remote_invitations: bool,
    /// "Sign-ins expire" (Settings → Users). On by default: a device that
    /// goes unused for `auth_token_idle_days` is signed out; one in regular
    /// use never is. Off keeps login tokens valid until revoked.
    pub auth_token_expiry: bool,
    pub auth_token_idle_days: i64,
    /// When expiry last took effect (Unix seconds). No device's idle window
    /// starts earlier. `None` until the server has started the clock.
    pub auth_token_expiry_since: Option<i64>,
    /// What the last backfill pass did, or `None` if none has run since boot.
    /// Reported here rather than in the per-library scan status because the
    /// backfill walks item ids, not libraries — and because this page is
    /// where an operator armed it, so it is where they will look for whether
    /// it worked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genre_backfill_last: Option<GenreBackfillReport>,
}

/// The subtitle-source store's diagnostics for the Maintenance card, with each
/// running ride-along named by its title: the producer knows only file ids.
/// A handful of keyed reads — one ride per running index pass.
async fn subtitle_store_diagnostics(
    state: &AppState,
    switch_on: bool,
) -> crate::subtitle_source::StoreDiagnostics {
    let mut diagnostics =
        crate::subtitle_source::diagnostics(switch_on, &state.runtime_cache_dir).await;
    let mut titles = HashMap::new();
    for ride in &mut diagnostics.riding {
        let Ok(Some(file)) = state.store.get_file(ride.file_id).await else {
            continue;
        };
        ride.item_id = file.item_id;
        ride.title = title_of(state, file.item_id, &mut titles).await;
    }
    diagnostics
}

/// Where [`settings_dto`] reads the settings table (E1b, contract §4.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsDtoSource {
    /// `GET`: a polled page, from this node's applied view.
    View,
    /// The `PUT` response: the web client renders it as the saved state, and
    /// it carries `live_tv_config_generation`, which the next save must echo
    /// — a lagging replica's older generation would make that save conflict.
    Authority,
}

async fn settings_dto(
    state: &AppState,
    source: SettingsDtoSource,
) -> Result<SettingsDto, ApiError> {
    // This page renders the settings as one administrative snapshot. On the
    // clustered backend, reading each field independently turns one response
    // into dozens of leader barriers; it can also mix values from different
    // commits. Cache usage below is the node-local physical inventory shared
    // by all playback writers, including restart leftovers and reservations.
    let settings = match source {
        SettingsDtoSource::View => state.applied.settings_snapshot().await?.values,
        SettingsDtoSource::Authority => Arc::new(state.store.settings_snapshot().await?),
    };
    let capacity_snapshot = state.store.resource_capacity_snapshot().await?;
    let setting = |key: &str| settings.get(key).cloned();
    let decoder_health_requested =
        setting(keys::DECODER_HEALTH_QUALIFIED_ARTIFACTS).as_deref() == Some("1");
    let live_tv = crate::live_tv::LiveTvConfig::from_snapshot(&settings, &state.node_id);
    let dvr = crate::live_tv::DvrConfig::from_snapshot(&settings);
    let server_name = setting(keys::SERVER_NAME).unwrap_or_else(|| state.server_name.clone());
    let tmdb_api_key = setting(keys::TMDB_API_KEY).unwrap_or_default();
    let omdb_api_key = setting(keys::OMDB_API_KEY).unwrap_or_default();
    let monarr_url = setting(keys::MONARR_URL).unwrap_or_default();
    let monarr_api_key = setting(keys::MONARR_API_KEY).unwrap_or_default();
    let trakt_client_id = setting(keys::TRAKT_CLIENT_ID).unwrap_or_default();
    let trakt_client_secret = setting(keys::TRAKT_CLIENT_SECRET).unwrap_or_default();
    let mut prefs = plurx_core::tracks::LangPrefs::default();
    if let Some(value) = setting(keys::AUDIO_LANG).filter(|value| !value.trim().is_empty()) {
        prefs.audio_lang = value.trim().to_owned();
    }
    if let Some(value) = setting(keys::SUB_LANG).filter(|value| !value.trim().is_empty()) {
        prefs.sub_lang = value.trim().to_owned();
    }
    if let Some(value) = setting(keys::SUB_MODE) {
        prefs.sub_mode = plurx_core::tracks::SubMode::parse(value.trim());
    }
    let stream_readrate = setting(keys::STREAM_READRATE)
        .unwrap_or_else(|| crate::http::stream::READRATE_DEFAULT.to_string());
    let transcode_rate_mode = setting(keys::TRANSCODE_RATE_MODE);
    let transcode_quality = setting(keys::TRANSCODE_QUALITY);
    let (transcode_rate_mode, transcode_quality, _) =
        crate::transcode::normalize_rate_control_request(
            transcode_rate_mode.as_deref(),
            transcode_quality.as_deref(),
        );
    // Unset stays unset on the wire. Presenting the family default as if it
    // were the stored request is what turned every read-modify-write client
    // (the bench harness's restore, any form Save) into an explicit
    // `bitrate` pin. The default is reported beside it, for display only.
    let transcode_rate_mode = transcode_rate_mode.map(|mode| mode.as_str().to_owned());
    let default_family = state
        .transcode
        .encoder_for_preference(setting(keys::HWACCEL).as_deref().unwrap_or_default());
    let transcode_rate_mode_default = default_family.default_rate_mode().as_str().to_owned();
    let transcode_rate_mode_default_encoder = default_family.family_name().to_owned();
    let transcode_quality_default = default_family.default_quality();
    let text = |v: Option<String>, default: &str| -> String {
        v.map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| default.to_owned())
    };
    let hls_readrate = text(
        setting(keys::HLS_READRATE),
        &crate::transcode::HLS_READRATE_DEFAULT.to_string(),
    );
    let hls_burst_secs = text(
        setting(keys::HLS_BURST_SECS),
        &crate::transcode::HLS_BURST_SECS_DEFAULT.to_string(),
    );
    let hls_ahead_max_secs = text(
        setting(keys::HLS_AHEAD_MAX_SECS),
        &crate::transcode::HLS_AHEAD_MAX_SECS_DEFAULT.to_string(),
    );
    let hls_ahead_max_bytes = text(
        setting(keys::HLS_AHEAD_MAX_BYTES),
        &crate::transcode::HLS_AHEAD_MAX_BYTES_DEFAULT.to_string(),
    );
    let hls_scratch_max_bytes = text(
        setting(keys::HLS_SCRATCH_MAX_BYTES),
        &crate::transcode::HLS_SCRATCH_MAX_BYTES_DEFAULT.to_string(),
    );
    let mins = |v: Option<String>| -> i64 {
        v.and_then(|v| v.trim().parse::<i64>().ok())
            .unwrap_or(0)
            .max(0)
    };
    let probe_retry_mins = mins(setting(keys::JOB_PROBE_RETRY_MINS));
    // Absent means the default here, not 0 — the settings page must show the
    // interval that is actually in force, or an admin reading "0" would
    // reasonably conclude nothing is retrying their artwork.
    let artwork_retry_mins = setting(keys::JOB_ARTWORK_RETRY_MINS)
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(keys::ARTWORK_RETRY_DEFAULT_MINS)
        .max(0);
    let transcode_cleanup_mins = mins(setting(keys::JOB_TRANSCODE_CLEANUP_MINS));
    let cache_produce_mins = mins(setting(keys::JOB_CACHE_PRODUCE_MINS));
    // One rule with cachekeep and the two switched preparation features:
    // unset is the 50 GB default, `0` is off.
    let cache_max_gb = crate::cachekeep::cache_budget(setting(keys::CACHE_MAX_GB).as_deref())
        .map_or(0, |bytes| i64::try_from(bytes >> 30).unwrap_or(i64::MAX));
    let cache_used_bytes =
        i64::try_from(state.playback_cache.used_bytes().await.map_err(|error| {
            ApiError::Internal(format!("reading playback cache usage: {error}"))
        })?)
        .unwrap_or(i64::MAX);
    let telemetry_retain_days = setting(keys::TELEMETRY_RETAIN_DAYS)
        .and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or(keys::TELEMETRY_RETAIN_DEFAULT_DAYS)
        .max(0);
    let playback_display_mode_match =
        setting(keys::PLAYBACK_DISPLAY_MODE_MATCH).is_some_and(|value| value.trim() == "1");
    // One parser owns the stored string. Three copies of this negated match
    // existed — here, in the preparer, and at the offline API boundary — and
    // none of them trimmed or folded case, so a hand-edited ` OFF ` read as
    // *enabled* on all three.
    let offline_enabled =
        plurx_core::store::stored_switch(setting(keys::OFFLINE_ENABLED).as_deref(), true);
    // The stored numbers, zero included: a stored zero is a real answer for
    // the hardware cap ("this GPU is doing something else"). Under Automatic
    // the number is kept only for older releases and admission ignores it.
    let transcode_stored = |value: Option<String>, default: usize| {
        value
            .and_then(|value| value.trim().parse::<i64>().ok())
            .filter(|value| *value >= 0)
            .unwrap_or(default as i64)
    };
    let transcode_max_hw_sessions = transcode_stored(
        setting(keys::MAX_HW_SESSIONS),
        crate::admission::DEFAULT_MAX_HW_SESSIONS,
    );
    let source_readers_per_root = crate::source_custody::capacity::readers_per_root(&settings);
    let source_readers_root_overrides = crate::source_custody::capacity::root_overrides(&settings);
    let storage_domain_source_readers = crate::source_custody::capacity::domain_readers(&settings);
    let transcode_software_pool_threads = transcode_stored(
        setting(keys::SW_POOL_THREADS),
        crate::admission::software_budget(),
    );
    let offline_integer = |value: Option<String>, default: i64| {
        value
            .and_then(|value| value.trim().parse::<i64>().ok())
            .unwrap_or(default)
            .max(0)
    };
    let offline_max_gb = offline_integer(
        setting(keys::OFFLINE_MAX_GB),
        super::offline::DEFAULT_GLOBAL_GB,
    );
    let offline_max_gb_per_user = offline_integer(
        setting(keys::OFFLINE_MAX_GB_PER_USER),
        super::offline::DEFAULT_USER_GB,
    );
    let offline_max_rows_per_user = offline_integer(
        setting(keys::OFFLINE_MAX_ROWS_PER_USER),
        super::offline::DEFAULT_USER_ROWS,
    );
    let scan_on_startup = setting(keys::JOB_SCAN_ON_STARTUP).is_some_and(|v| v.trim() == "1");
    let dv_disk_keep_original = !matches!(
        setting(keys::LIBRARY_DV_DISK_KEEP_ORIGINAL).as_deref(),
        Some("0" | "false" | "off" | "no")
    );
    let dv_disk_convert_parallel = setting(keys::LIBRARY_DV_DISK_CONVERT_PARALLEL)
        .and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or(1)
        .clamp(1, 8);
    let genre_backfill = setting(keys::GENRE_BACKFILL).is_some_and(|v| v.trim() == "1");
    let cluster_media_pool_enabled =
        setting(keys::CLUSTER_MEDIA_POOL_ENABLED).as_deref() == Some("1");
    let cluster_media_pool_ready = state.media_pool.remote_rollout_ready().await;
    let cluster_session_takeover_enabled =
        setting(keys::CLUSTER_SESSION_TAKEOVER_ENABLED).as_deref() == Some("1");
    let cluster_clock_guard_enforced = plurx_core::store::stored_switch(
        setting(keys::CLUSTER_CLOCK_GUARD_ENFORCED).as_deref(),
        false,
    );
    let vod_output_preparation =
        crate::vodserve::OutputPreparation::parse(setting(keys::VOD_OUTPUT_PREPARATION).as_deref())
            .as_str();
    let analysis_max_attempts = plurx_core::store::bounded_analysis_max_attempts(
        setting(keys::ANALYSIS_MAX_ATTEMPTS).as_deref(),
    );
    let analysis_lease_secs = plurx_core::store::bounded_analysis_lease_secs(
        setting(keys::ANALYSIS_LEASE_SECS).as_deref(),
    );
    let analysis_backoff_base_secs = plurx_core::store::bounded_analysis_backoff_base_secs(
        setting(keys::ANALYSIS_BACKOFF_BASE_SECS).as_deref(),
    );
    let analysis_backoff_max_secs = plurx_core::store::bounded_analysis_backoff_max_secs(
        setting(keys::ANALYSIS_BACKOFF_MAX_SECS).as_deref(),
    )
    .max(analysis_backoff_base_secs);
    let subtitle_window_secs = plurx_core::store::bounded_subtitle_window_seconds(
        setting(keys::SUBTITLE_WINDOW_SECS).as_deref(),
    );
    Ok(SettingsDto {
        server_name,
        library_channel_subject_matching_enabled: plurx_core::store::stored_switch(
            setting(super::channel_subjects::ENABLE_KEY).as_deref(),
            true,
        ),
        jellyfin_compatibility_enabled: plurx_core::store::stored_switch(
            setting(keys::JELLYFIN_COMPATIBILITY_ENABLED).as_deref(),
            false,
        ),
        library_channels_enabled: plurx_core::store::stored_switch(
            setting(keys::LIBRARY_CHANNELS_ENABLED).as_deref(),
            false,
        ),
        live_tv_enabled: live_tv.enabled,
        live_tv_device_ipv4: live_tv
            .device_ipv4
            .map(|address| address.to_string())
            .unwrap_or_default(),
        live_tv_owner_node_id: live_tv.owner_node_id,
        live_tv_max_sessions: live_tv.max_sessions,
        live_tv_output_height: live_tv.output_height,
        live_tv_max_output_height: live_tv.max_output_height,
        live_tv_deinterlace_output: live_tv.deinterlace_output.as_str().to_owned(),
        live_tv_config_generation: live_tv.generation,
        live_tv_transition_from_owner_node_id: String::new(),
        live_tv_transition_drain_before: 0,
        live_tv_guide_source: live_tv.guide_source.as_str().to_owned(),
        live_tv_xmltv_url: live_tv.xmltv_url,
        live_tv_guide_hours: live_tv.guide_hours,
        dvr_enabled: dvr.enabled,
        dvr_root: dvr.root,
        dvr_free_floor_gb: dvr.free_floor_gb,
        dvr_tuner_reserve: dvr.tuner_reserve,
        dvr_pad_start_s: dvr.pad_start_s,
        dvr_pad_end_s: dvr.pad_end_s,
        dvr_reminder_lead_s: dvr.reminder_lead_s,
        dvr_webhook_url: dvr.webhook_url,
        tmdb_configured: !tmdb_api_key.is_empty(),
        tmdb_api_key,
        omdb_configured: !omdb_api_key.is_empty(),
        omdb_api_key,
        monarr_configured: !monarr_url.is_empty() && !monarr_api_key.is_empty(),
        monarr_url,
        monarr_api_key,
        monarr_watched_sync: setting(keys::MONARR_WATCHED_SYNC).unwrap_or_default() == "1",
        trakt_configured: !trakt_client_id.is_empty() && !trakt_client_secret.is_empty(),
        trakt_client_id,
        trakt_client_secret,
        default_audio_lang: prefs.audio_lang,
        default_sub_lang: prefs.sub_lang,
        sub_mode: prefs.sub_mode.as_str().to_owned(),
        stream_readrate,
        content_aware_encoding: true,
        content_encoding_scorer_ready: state.transcode.content_encoding_scorer_ready(),
        content_encoding_applicability: state
            .transcode
            .content_encoding_applicability(&setting(keys::HWACCEL).unwrap_or_default()),
        vod_reorder_frames: setting(keys::VOD_REORDER_FRAMES)
            .as_deref()
            .and_then(|v| v.parse::<u8>().ok())
            .filter(|v| matches!(v, 0 | 2))
            .unwrap_or(0),
        transcode_rate_mode,
        transcode_quality,
        transcode_rate_mode_default,
        transcode_rate_mode_default_encoder,
        transcode_quality_default,
        hls_readrate,
        hls_burst_secs,
        hls_ahead_max_secs,
        hls_ahead_max_bytes,
        hls_scratch_max_bytes,
        hls_typeless_sliding: true,
        vod_presentation: setting(keys::VOD_PRESENTATION).as_deref() != Some("0"),
        vod_live_recovery: plurx_core::store::stored_switch(
            setting(keys::VOD_LIVE_RECOVERY).as_deref(),
            true,
        ),
        playback_control_protocol_v1: plurx_core::store::stored_switch(
            setting(keys::PLAYBACK_CONTROL_PROTOCOL_V1).as_deref(),
            true,
        ),
        prepared_quality_handoff: plurx_core::store::stored_switch(
            setting(keys::PREPARED_QUALITY_HANDOFF).as_deref(),
            true,
        ),
        automatic_decoder_recovery: plurx_core::store::stored_switch(
            setting(keys::AUTOMATIC_DECODER_RECOVERY).as_deref(),
            false,
        ),
        macos_video_processing_enabled: plurx_core::store::stored_switch(
            setting(keys::MACOS_VIDEO_PROCESSING_ENABLED).as_deref(),
            false,
        ),
        macos_hevc_output_enabled: plurx_core::store::stored_switch(
            setting(keys::MACOS_HEVC_OUTPUT_ENABLED).as_deref(),
            false,
        ),
        macos_video_processing: state.transcode.macos_video_diagnostics(),
        linux_dolby_processing: state.transcode.linux_dolby_diagnostics(),
        decoder_health_qualified_artifacts: decoder_health_requested,
        hevc_unverified_copy: plurx_core::store::stored_switch(
            setting(keys::HEVC_UNVERIFIED_COPY).as_deref(),
            false,
        ),
        decoder_health_qualification: DecoderHealthQualification::of(
            &state.transcode.published_artifact_qualification(),
            decoder_health_requested,
        ),
        // Both through the shared parser, so the card cannot say off while the
        // server serves on. Absent is on for the conversion, which is the
        // default the environment variable it replaced also had.
        pgs_overlay: plurx_core::store::stored_switch(setting(keys::PGS_OVERLAY).as_deref(), false),
        dolby_vision_convert: plurx_core::store::stored_switch(
            setting(keys::DV_CONVERT).as_deref(),
            true,
        ),
        dolby_vision_display_target: plurx_core::store::stored_switch(
            setting(keys::DV_DISPLAY_TARGET).as_deref(),
            false,
        ),
        dolby_vision_hdr_processing: plurx_core::store::stored_switch(
            setting(keys::DV_HDR_PROCESSING).as_deref(),
            false,
        ),
        dolby_vision_fel_reencode: plurx_core::store::stored_switch(
            setting(keys::DV_FEL_REENCODE).as_deref(),
            false,
        ),
        dolby_vision_refit_web: plurx_core::store::stored_switch(
            setting(keys::DV_REFIT_WEB).as_deref(),
            false,
        ),
        dolby_vision_refit_apple: plurx_core::store::stored_switch(
            setting(keys::DV_REFIT_APPLE).as_deref(),
            false,
        ),
        dolby_vision_refit_android: plurx_core::store::stored_switch(
            setting(keys::DV_REFIT_ANDROID).as_deref(),
            false,
        ),
        dolby_vision_refit_linux: plurx_core::store::stored_switch(
            setting(keys::DV_REFIT_LINUX).as_deref(),
            false,
        ),
        vod_working_set_bytes: setting(keys::VOD_WORKING_SET_BYTES).unwrap_or_default(),
        vod_block_budget_secs: setting(keys::VOD_BLOCK_BUDGET_SECS).unwrap_or_default(),
        vod_materialize_budget_secs: setting(keys::VOD_MATERIALIZE_BUDGET_SECS).unwrap_or_default(),
        vod_blocked_get_cap: setting(keys::VOD_BLOCKED_GET_CAP).unwrap_or_default(),
        // The floor the scheduler reads, so a page never offers back a value
        // this endpoint refuses (an older node may still have stored 0).
        vod_index_mins: setting(keys::VOD_INDEX_MINS).map_or(15, |value| mins(Some(value)).max(15)),
        bounded_replica_reads: plurx_core::store::stored_switch(
            setting(keys::BOUNDED_REPLICA_READS).as_deref(),
            state.catalogue.bounded_reads_default(),
        ),
        sharing_enabled: plurx_core::store::stored_switch(
            setting(keys::SHARING_ENABLED).as_deref(),
            false,
        ),
        analysis_max_attempts,
        analysis_lease_secs,
        analysis_backoff_base_secs,
        analysis_backoff_max_secs,
        subtitle_window_secs,
        subtitle_stored_sources: plurx_core::store::stored_switch(
            setting(keys::SUBTITLE_STORED_SOURCES).as_deref(),
            true,
        ),
        subtitle_cluster_sources: plurx_core::store::stored_switch(
            setting(keys::SUBTITLE_CLUSTER_SOURCES).as_deref(),
            false,
        ),
        subtitle_backfill: plurx_core::store::stored_switch(
            setting(keys::SUBTITLE_BACKFILL).as_deref(),
            false,
        ),
        chapter_thumbnails: plurx_core::store::stored_switch(
            setting(keys::CHAPTER_THUMBNAILS).as_deref(),
            true,
        ),
        scrub_previews: plurx_core::store::stored_switch(
            setting(keys::SCRUB_PREVIEWS).as_deref(),
            true,
        ),
        subtitle_store: subtitle_store_diagnostics(
            state,
            plurx_core::store::stored_switch(
                setting(keys::SUBTITLE_STORED_SOURCES).as_deref(),
                true,
            ),
        )
        .await,
        cluster_media_pool_enabled,
        cluster_media_pool_ready,
        cluster_session_takeover_enabled,
        cluster_clock_guard_enforced,
        cluster_present_nodes: plurx_core::store::stored_switch(
            setting(keys::CLUSTER_PRESENT_NODES).as_deref(),
            false,
        ),
        cluster_public_url: super::public_url::stored(setting(keys::CLUSTER_PUBLIC_URL).as_deref())
            .unwrap_or_default(),
        vod_output_preparation,
        vod_rolling_retention: true,
        probe_retry_mins,
        artwork_retry_mins,
        transcode_cleanup_mins,
        cache_produce_mins,
        cache_max_gb,
        cache_used_bytes,
        telemetry_retain_days,
        playback_network_priors: true,
        playback_auto_abr: true,
        playback_display_aware_auto: true,
        playback_display_mode_match,
        transcode_max_hw_sessions,
        transcode_software_pool_threads,
        source_readers_per_root,
        source_readers_root_overrides,
        storage_domain_source_readers,
        transcode_capacity_settings: {
            let mut values = capacity_snapshot.as_ref().map_or_else(
                || settings.as_ref().clone(),
                |snapshot| snapshot.values.clone(),
            );
            if capacity_snapshot.is_none() {
                values.remove(keys::MAX_HW_SESSIONS_PROVENANCE);
                values.remove(keys::SW_POOL_THREADS_PROVENANCE);
            }
            plurx_core::resource_settings::ResourceSettings::from_snapshot(&values)
        },
        transcode_capacity_revision: capacity_snapshot.map(|snapshot| snapshot.revision),
        offline_enabled,
        offline_max_gb,
        offline_max_gb_per_user,
        offline_max_rows_per_user,
        scan_on_startup,
        dv_disk_keep_original,
        dv_disk_convert_parallel,
        backup_destination: setting(keys::BACKUP_DESTINATION).unwrap_or_default(),
        backup_schedule_utc: setting(keys::BACKUP_SCHEDULE_UTC)
            .unwrap_or_else(|| "02:30".to_owned()),
        backup_keep: setting(keys::BACKUP_KEEP)
            .and_then(|value| value.trim().parse::<i64>().ok())
            .unwrap_or(14)
            .clamp(1, 365),
        genre_backfill,
        cinema_remote_control: setting(super::remote::FEATURE_KEY).as_deref() == Some("1"),
        cinema_remote_invitations: setting("cinema.remote_invitations").as_deref() == Some("1"),
        auth_token_expiry: plurx_core::store::stored_switch(
            setting(keys::AUTH_TOKEN_EXPIRY_ENABLED).as_deref(),
            true,
        ),
        auth_token_idle_days: plurx_core::auth::token_idle_days(
            setting(keys::AUTH_TOKEN_IDLE_DAYS).as_deref(),
        ),
        auth_token_expiry_since: setting(keys::AUTH_TOKEN_EXPIRY_SINCE)
            .and_then(|value| value.trim().parse().ok()),
        genre_backfill_last: state.jobs.last_genre_backfill().await,
    })
}

/// GET /api/v1/settings (admin)
/// What this node measured about its own decode and artifact identities.
///
/// Read-only, and reported next to the request rather than instead of it. The
/// legacy `namespace` and `enforcing` fields remain conservative whole-node
/// facts. The additive policy fields report an advisory-only request even when
/// only a subset of paths can produce verified artifacts.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct DecoderHealthQualification {
    /// Legacy whole-node namespace. Qualified only when every selectable path
    /// is measured and uniquely covered; path-scoped mixed state is described
    /// below.
    pub namespace: String,
    /// Legacy whole-node enforcement fact.
    pub enforcing: bool,
    /// Whether the published path-scoped operator policy is enabled. Missing
    /// prerequisites never turn this back off.
    #[serde(default)]
    pub policy_enabled: bool,
    /// Namespace the enabled policy requests for each uniquely covered path.
    #[serde(default = "unqualified_artifact_namespace")]
    pub requested_namespace: String,
    /// Explicitly states that `covered_paths_v2` are the enforcement unit and
    /// the node can therefore use mixed namespaces.
    #[serde(default)]
    pub path_scoped: bool,
    /// Whether this node *could* enforce them if asked — that is, whether a
    /// retained diagnostic contract covers its own FFmpeg build for at least
    /// one decoder it measured.
    pub eligible: bool,
    /// The FFmpeg version this node measured for itself, if any.
    pub measured_build: Option<String>,
    /// Legacy software-only `codec/decoder` pairs the startup probe measured.
    pub measured_decoders: Vec<String>,
    /// Legacy software-only subset a retained contract covers on this build.
    pub covered_decoders: Vec<String>,
    /// Versioned backend-aware `codec/backend/decoder` paths.
    #[serde(default)]
    pub measured_paths_v2: Vec<String>,
    /// Versioned backend-aware subset uniquely covered on this build.
    #[serde(default)]
    pub covered_paths_v2: Vec<String>,
    /// Legacy field name for a machine-readable readiness advisory.
    pub refusal: Option<String>,
    /// One advisory sentence an operator can act on.
    pub explanation: Option<String>,
    /// The stored request differs from the one this node published, so a
    /// restart is owed before the request means anything.
    ///
    /// The pair is the point. Reporting only the published answer would hide a
    /// saved change; reporting only the request would claim a change that has
    /// not happened. Both are true facts about different things.
    pub pending_restart: bool,
}

fn unqualified_artifact_namespace() -> String {
    plurx_core::transcode::UNQUALIFIED_ARTIFACT_NAMESPACE.to_owned()
}

impl DecoderHealthQualification {
    /// `published` is what this node decided at start; `requested` is what the
    /// store says now. Everything else here describes the published answer,
    /// because that is what planning uses — a surface reporting a fresh
    /// recomputation would say "enforcing" on a node that is not.
    fn of(readiness: &crate::transcode::ArtifactQualificationReadiness, requested: bool) -> Self {
        let path =
            |(codec, backend, decoder): &(String, plurx_core::transcode::DecodeBackend, String)| {
                format!("{codec}/{}/{decoder}", backend.name())
            };
        let legacy_pair =
            |(codec, backend, decoder): &(String, plurx_core::transcode::DecodeBackend, String)| {
                (*backend == plurx_core::transcode::DecodeBackend::Software)
                    .then(|| format!("{codec}/{decoder}"))
            };
        Self {
            namespace: readiness.effective.namespace().to_owned(),
            enforcing: readiness.effective.enforces_receipt(),
            policy_enabled: readiness.requested,
            requested_namespace: (if readiness.requested {
                plurx_core::transcode::ArtifactQualification::HealthQualified
            } else {
                plurx_core::transcode::ArtifactQualification::Unqualified
            })
            .namespace()
            .to_owned(),
            path_scoped: true,
            eligible: readiness.eligible(),
            measured_build: readiness.measured_build.clone(),
            measured_decoders: readiness
                .measured_decoders
                .iter()
                .filter_map(legacy_pair)
                .collect(),
            covered_decoders: readiness
                .covered_decoders
                .iter()
                .filter_map(legacy_pair)
                .collect(),
            measured_paths_v2: readiness.measured_decoders.iter().map(path).collect(),
            covered_paths_v2: readiness.covered_decoders.iter().map(path).collect(),
            refusal: readiness.refusal.map(|refusal| refusal.name().to_owned()),
            explanation: readiness
                .refusal
                .map(|refusal| refusal.explanation().to_owned()),
            pending_restart: requested != readiness.requested,
        }
    }
}

pub async fn get_settings(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<SettingsDto>, ApiError> {
    Ok(Json(settings_dto(&state, SettingsDtoSource::View).await?))
}

/// PUT /api/v1/settings/transcode-capacity. Separate transaction boundary:
/// a stale capacity form cannot partially commit unrelated settings.
pub async fn update_resource_capacity(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(update): Json<plurx_core::resource_settings::CapacityUpdate>,
) -> Result<Json<SettingsDto>, ApiError> {
    let snapshot = state.store.resource_capacity_snapshot().await?.ok_or_else(|| ApiError::Conflict("resource provenance schema unavailable; ordinary legacy playback remains supported".into()))?;
    update
        .validate(&snapshot)
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    if !state.store.put_resource_capacity(&update).await? {
        return Err(ApiError::Conflict(
            "resource limits changed; reload before choosing a mode".into(),
        ));
    }
    Ok(Json(
        settings_dto(&state, SettingsDtoSource::Authority).await?,
    ))
}

#[derive(Deserialize)]
pub struct UpdateSettings {
    /// Rename the logical server on every voter. Configuration is only the
    /// bootstrap seed and is not edited by this operation.
    pub server_name: Option<String>,
    pub jellyfin_compatibility_enabled: Option<bool>,
    pub library_channels_enabled: Option<bool>,
    pub library_channel_subject_matching_enabled: Option<bool>,
    /// HDHomeRun settings are a generation-CAS tuple. Save the address/owner
    /// while disabled, run readiness, then enable in a separate request.
    pub live_tv_enabled: Option<bool>,
    pub live_tv_device_ipv4: Option<String>,
    /// Legacy; accepted and ignored since #537 (the owner is always the
    /// node that answers). See `update_settings`.
    pub live_tv_owner_node_id: Option<String>,
    pub live_tv_max_sessions: Option<u8>,
    pub live_tv_output_height: Option<u16>,
    /// Advisory quality ceiling for subsequent tunes. Zero preserves source
    /// resolution whenever the client can accept it.
    pub live_tv_max_output_height: Option<u16>,
    /// Advisory output cadence for the software Live TV deinterlacer. This is
    /// deliberately outside the tuner generation tuple and remains editable
    /// while Live TV is enabled.
    pub live_tv_deinterlace_output: Option<String>,
    pub live_tv_config_generation: Option<i64>,
    /// Programme-guide selection. Information settings, not tuner settings:
    /// they ride the same generation CAS but stay editable while Live TV is
    /// enabled, because turning a read-only feed on must not drain viewers.
    pub live_tv_guide_source: Option<String>,
    pub live_tv_xmltv_url: Option<String>,
    pub live_tv_guide_hours: Option<u16>,
    /// Recording. Plain settings, deliberately outside the Live TV generation
    /// CAS: none of them changes a tuner tuple, and riding that CAS would make
    /// an operator disable Live TV — draining every viewer — to change a
    /// padding default.
    pub dvr_enabled: Option<bool>,
    pub dvr_root: Option<String>,
    pub dvr_free_floor_gb: Option<i64>,
    pub dvr_tuner_reserve: Option<u8>,
    pub dvr_pad_start_s: Option<i64>,
    pub dvr_pad_end_s: Option<i64>,
    pub dvr_reminder_lead_s: Option<i64>,
    /// Empty string clears it, as the other outbound-endpoint settings do.
    pub dvr_webhook_url: Option<String>,
    pub backup_destination: Option<String>,
    pub backup_schedule_utc: Option<String>,
    pub backup_keep: Option<i64>,
    /// Legacy single-owner attestation (`{node_id, …}`), still sent by shipped
    /// native clients. Accepted and ignored since #537; see `update_settings`.
    pub live_tv_fenced_owner: Option<serde_json::Value>,
    /// Set the TMDB API key. Empty string clears it. Absent leaves it as-is.
    pub tmdb_api_key: Option<String>,
    /// Set the OMDb API key. Empty string clears it. Absent leaves it as-is.
    pub omdb_api_key: Option<String>,
    /// Trakt app credentials; same empty-clears semantics.
    pub trakt_client_id: Option<String>,
    pub trakt_client_secret: Option<String>,
    /// Curator pairing for the coming-soon rail; same empty-clears semantics.
    pub monarr_url: Option<String>,
    pub monarr_api_key: Option<String>,
    pub monarr_watched_sync: Option<bool>,
    /// VOD session-creation kill switch, serving budgets, and index cadence;
    /// absent leaves each as-is. Disabling refuses HLS rather than restoring
    /// the removed live engine. `vod_working_set_bytes` refuses 0.
    pub vod_presentation: Option<bool>,
    pub vod_live_recovery: Option<bool>,
    pub playback_control_protocol_v1: Option<bool>,
    pub prepared_quality_handoff: Option<bool>,
    pub automatic_decoder_recovery: Option<bool>,
    pub macos_video_processing_enabled: Option<bool>,
    pub macos_hevc_output_enabled: Option<bool>,
    pub decoder_health_qualified_artifacts: Option<bool>,
    pub hevc_unverified_copy: Option<bool>,
    pub pgs_overlay: Option<bool>,
    pub dolby_vision_convert: Option<bool>,
    pub dolby_vision_hdr_processing: Option<bool>,
    pub dolby_vision_display_target: Option<bool>,
    pub dolby_vision_fel_reencode: Option<bool>,
    pub dolby_vision_refit_web: Option<bool>,
    pub dolby_vision_refit_apple: Option<bool>,
    pub dolby_vision_refit_android: Option<bool>,
    pub dolby_vision_refit_linux: Option<bool>,
    pub vod_working_set_bytes: Option<String>,
    pub vod_block_budget_secs: Option<String>,
    pub vod_materialize_budget_secs: Option<String>,
    pub vod_blocked_get_cap: Option<String>,
    pub vod_index_mins: Option<i64>,
    pub bounded_replica_reads: Option<bool>,
    pub sharing_enabled: Option<bool>,
    pub analysis_max_attempts: Option<i64>,
    pub analysis_lease_secs: Option<i64>,
    pub analysis_backoff_base_secs: Option<i64>,
    pub analysis_backoff_max_secs: Option<i64>,
    pub subtitle_window_secs: Option<i64>,
    pub subtitle_stored_sources: Option<bool>,
    pub subtitle_cluster_sources: Option<bool>,
    pub subtitle_backfill: Option<bool>,
    pub chapter_thumbnails: Option<bool>,
    pub scrub_previews: Option<bool>,
    /// Playback language defaults. ISO 639 codes ("eng"); mode is
    /// "auto" | "always" | "off".
    pub default_audio_lang: Option<String>,
    pub default_sub_lang: Option<String>,
    pub sub_mode: Option<String>,
    /// Remux delivery pace, a multiple of real time; "0" disables the limit.
    pub stream_readrate: Option<String>,
    /// N1 requested rate-control family. Whenever either rate-control field is
    /// sent, both are required so a replicated update is one complete pair.
    /// A quality request is behavior-probed before the effective snapshot
    /// changes; a refused driver remains VBR. JSON `null` clears the request
    /// back to each encoder family's code default (absent = unchanged).
    #[serde(default, deserialize_with = "deserialize_nullable")]
    pub transcode_rate_mode: Option<Option<String>>,
    /// Reorder requests retain their independent validation.
    pub vod_reorder_frames: Option<u8>,
    /// JSON null clears the override back to the family-tuned default.
    #[serde(default, deserialize_with = "deserialize_nullable")]
    pub transcode_quality: Option<Option<u8>>,
    /// HLS session pacing: rate (x real time, "0" unpaced), opening burst in
    /// seconds, and the ahead-of-playhead window in seconds ("0" unbounded).
    pub hls_readrate: Option<String>,
    pub hls_burst_secs: Option<String>,
    pub hls_ahead_max_secs: Option<String>,
    pub hls_ahead_max_bytes: Option<String>,
    pub hls_scratch_max_bytes: Option<String>,
    /// Legacy-peer compatibility only; cannot change this binary's playlist
    /// contract. Accepted while older settings clients may still send it.
    pub hls_typeless_sliding: Option<bool>,
    /// Enable remote live-session placement cluster-wide. Enabling is refused
    /// until every committed voter is freshly publishing this protocol;
    /// disabling always succeeds.
    pub cluster_media_pool_enabled: Option<bool>,
    /// Replace an expired remote HLS owner while retaining the public session
    /// id. Requires remote placement to remain enabled and rollout-ready.
    pub cluster_session_takeover_enabled: Option<bool>,
    /// Turn the cluster clock guard's refusals on or off cluster-wide. Never
    /// refused: readiness prerequisites are advisory only.
    pub cluster_clock_guard_enforced: Option<bool>,
    pub cluster_present_nodes: Option<bool>,
    /// An http(s) origin, or empty to clear it. Only its form is checked.
    pub cluster_public_url: Option<String>,
    /// `off`, `copy` or `copy_and_encoded`. Never refused by readiness;
    /// turning it off cancels queued rows of the kinds it no longer admits.
    pub vod_output_preparation: Option<String>,
    /// Server-wide job intervals in minutes; 0 turns one off.
    pub probe_retry_mins: Option<i64>,
    pub artwork_retry_mins: Option<i64>,
    pub transcode_cleanup_mins: Option<i64>,
    pub cache_produce_mins: Option<i64>,
    pub cache_max_gb: Option<i64>,
    pub telemetry_retain_days: Option<i64>,
    pub playback_display_mode_match: Option<bool>,
    /// Encoder capacity. Bounded rather than free-form, because both numbers
    /// buy hardware that does not exist if they are wrong: a hardware cap
    /// above the encoders a node has admits sessions that then fail at
    /// `ffmpeg`, and a software pool wider than the machine turns one stream's
    /// stall into every stream's.
    ///
    /// The bounds are wide on purpose. A control must be able to write back
    /// every value its own page can display, and the DTO reports what is
    /// stored rather than what this API would have accepted.
    pub transcode_max_hw_sessions: Option<i64>,
    pub transcode_software_pool_threads: Option<i64>,
    /// Background source readers per library root, 1-16; default 2.
    pub source_readers_per_root: Option<i64>,
    /// Per-root overrides, 1-16; `null` returns the root to the cluster default.
    pub source_readers_root_overrides: Option<std::collections::BTreeMap<String, Option<i64>>>,
    /// Explicit aggregate per-domain caps, 1-16; `null` removes the cap.
    pub storage_domain_source_readers: Option<std::collections::BTreeMap<String, Option<i64>>>,
    pub offline_enabled: Option<bool>,
    pub offline_max_gb: Option<i64>,
    pub offline_max_gb_per_user: Option<i64>,
    pub offline_max_rows_per_user: Option<i64>,
    pub scan_on_startup: Option<bool>,
    pub dv_disk_keep_original: Option<bool>,
    pub dv_disk_convert_parallel: Option<i64>,
    /// Arm or disarm the one-off genre backfill.
    pub genre_backfill: Option<bool>,
    pub cinema_remote_control: Option<bool>,
    pub cinema_remote_invitations: Option<bool>,
    /// "Sign-ins expire". Switching it on (from off) restarts the idle clock
    /// at that moment, so enabling it never signs a device out on the spot.
    pub auth_token_expiry: Option<bool>,
    /// The idle window in whole days, 1..=3650.
    pub auth_token_idle_days: Option<i64>,
}

struct PreparedLiveTvUpdate {
    expected_generation: i64,
    candidate: crate::live_tv::LiveTvConfig,
}

fn live_tv_setting_values(config: &crate::live_tv::LiveTvConfig) -> Vec<(&'static str, String)> {
    vec![
        (
            keys::LIVE_TV_ENABLED,
            if config.enabled { "1" } else { "0" }.to_owned(),
        ),
        (
            keys::LIVE_TV_DEVICE_IPV4,
            config
                .device_ipv4
                .map(|address| address.to_string())
                .unwrap_or_default(),
        ),
        (keys::LIVE_TV_OWNER_NODE_ID, config.owner_node_id.clone()),
        (keys::LIVE_TV_MAX_SESSIONS, config.max_sessions.to_string()),
        (
            keys::LIVE_TV_OUTPUT_HEIGHT,
            config.output_height.to_string(),
        ),
        (
            keys::LIVE_TV_MAX_OUTPUT_HEIGHT,
            config.max_output_height.to_string(),
        ),
        // The retired handoff barrier is still written as "no handoff" so a
        // binary from before #537 that reads it in a mixed cluster sees none.
        (keys::LIVE_TV_TRANSITION_FROM_OWNER_NODE_ID, String::new()),
        (keys::LIVE_TV_TRANSITION_DRAIN_BEFORE, "0".to_owned()),
        (
            keys::LIVE_TV_CONFIG_GENERATION,
            config.generation.to_string(),
        ),
        (
            keys::LIVE_TV_GUIDE_SOURCE,
            config.guide_source.as_str().to_owned(),
        ),
        (keys::LIVE_TV_XMLTV_URL, config.xmltv_url.clone()),
        (keys::LIVE_TV_GUIDE_HOURS, config.guide_hours.to_string()),
    ]
}

impl UpdateSettings {
    /// Live TV is protected by its own generation CAS. Mixing it into the
    /// legacy aggregate PATCH would let an unrelated setting commit before a
    /// losing CAS reports 409, so the API makes that transaction boundary
    /// explicit.
    fn has_non_live_tv_update(&self) -> bool {
        self.jellyfin_compatibility_enabled.is_some()
            || self.server_name.is_some()
            || self.tmdb_api_key.is_some()
            || self.omdb_api_key.is_some()
            || self.trakt_client_id.is_some()
            || self.trakt_client_secret.is_some()
            || self.monarr_url.is_some()
            || self.monarr_api_key.is_some()
            || self.monarr_watched_sync.is_some()
            || self.vod_presentation.is_some()
            || self.vod_live_recovery.is_some()
            || self.playback_control_protocol_v1.is_some()
            || self.prepared_quality_handoff.is_some()
            || self.automatic_decoder_recovery.is_some()
            || self.macos_video_processing_enabled.is_some()
            || self.macos_hevc_output_enabled.is_some()
            || self.decoder_health_qualified_artifacts.is_some()
            || self.hevc_unverified_copy.is_some()
            || self.pgs_overlay.is_some()
            || self.dolby_vision_convert.is_some()
            || self.dolby_vision_hdr_processing.is_some()
            || self.dolby_vision_display_target.is_some()
            || self.dolby_vision_fel_reencode.is_some()
            || self.dolby_vision_refit_web.is_some()
            || self.dolby_vision_refit_apple.is_some()
            || self.dolby_vision_refit_android.is_some()
            || self.dolby_vision_refit_linux.is_some()
            || self.vod_working_set_bytes.is_some()
            || self.vod_block_budget_secs.is_some()
            || self.vod_materialize_budget_secs.is_some()
            || self.vod_index_mins.is_some()
            || self.bounded_replica_reads.is_some()
            || self.sharing_enabled.is_some()
            || self.analysis_max_attempts.is_some()
            || self.analysis_lease_secs.is_some()
            || self.analysis_backoff_base_secs.is_some()
            || self.analysis_backoff_max_secs.is_some()
            || self.subtitle_window_secs.is_some()
            || self.subtitle_stored_sources.is_some()
            || self.subtitle_cluster_sources.is_some()
            || self.subtitle_backfill.is_some()
            || self.chapter_thumbnails.is_some()
            || self.scrub_previews.is_some()
            || self.live_tv_deinterlace_output.is_some()
            || self.default_audio_lang.is_some()
            || self.default_sub_lang.is_some()
            || self.sub_mode.is_some()
            || self.stream_readrate.is_some()
            || self.vod_reorder_frames.is_some()
            || self.transcode_rate_mode.is_some()
            || self.transcode_quality.is_some()
            || self.hls_readrate.is_some()
            || self.hls_burst_secs.is_some()
            || self.hls_ahead_max_secs.is_some()
            || self.hls_ahead_max_bytes.is_some()
            || self.hls_scratch_max_bytes.is_some()
            || self.hls_typeless_sliding.is_some()
            || self.cluster_media_pool_enabled.is_some()
            || self.cluster_session_takeover_enabled.is_some()
            || self.cluster_clock_guard_enforced.is_some()
            || self.cluster_present_nodes.is_some()
            || self.cluster_public_url.is_some()
            || self.vod_output_preparation.is_some()
            || self.probe_retry_mins.is_some()
            || self.artwork_retry_mins.is_some()
            || self.transcode_cleanup_mins.is_some()
            || self.cache_produce_mins.is_some()
            || self.cache_max_gb.is_some()
            || self.telemetry_retain_days.is_some()
            || self.playback_display_mode_match.is_some()
            || self.transcode_max_hw_sessions.is_some()
            || self.transcode_software_pool_threads.is_some()
            || self.source_readers_per_root.is_some()
            || self.source_readers_root_overrides.is_some()
            || self.storage_domain_source_readers.is_some()
            || self.offline_enabled.is_some()
            || self.offline_max_gb.is_some()
            || self.offline_max_gb_per_user.is_some()
            || self.offline_max_rows_per_user.is_some()
            || self.scan_on_startup.is_some()
            || self.dv_disk_keep_original.is_some()
            || self.dv_disk_convert_parallel.is_some()
            || self.genre_backfill.is_some()
            || self.cinema_remote_control.is_some()
            || self.cinema_remote_invitations.is_some()
            || self.auth_token_expiry.is_some()
            || self.auth_token_idle_days.is_some()
            // The DVR settings are their own transaction boundary for the same
            // reason the Live TV tuple is: mixing them would let one commit
            // while the other's CAS reports 409.
            || self.dvr_enabled.is_some()
            || self.dvr_root.is_some()
            || self.dvr_free_floor_gb.is_some()
            || self.dvr_tuner_reserve.is_some()
            || self.dvr_pad_start_s.is_some()
            || self.dvr_pad_end_s.is_some()
            || self.dvr_reminder_lead_s.is_some()
            || self.dvr_webhook_url.is_some()
    }
}

/// Preserve the distinction between an absent PATCH-style field and an
/// explicit JSON null. Serde's ordinary `Option<Option<T>>` collapses both;
/// the harness needs null to restore an originally-unset quality override.
fn deserialize_nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// PUT /api/v1/settings (admin)
pub async fn update_settings(
    admin: AdminUser,
    State(state): State<AppState>,
    Json(req): Json<UpdateSettings>,
) -> Result<Json<SettingsDto>, ApiError> {
    // This handler accepts a PATCH-shaped aggregate but persists one setting at
    // a time. Validate and normalize every fallible input before the first
    // write, so a later bad field cannot leave an earlier policy change in
    // force despite returning 400/409. This matters especially for destructive
    // policies such as `dv_disk_keep_original = false`.
    if let Some(days) = req.auth_token_idle_days {
        if !(plurx_core::auth::TOKEN_IDLE_DAYS_MIN..=plurx_core::auth::TOKEN_IDLE_DAYS_MAX)
            .contains(&days)
        {
            return Err(ApiError::BadRequest(format!(
                "sign-in expiry must be between {} and {} days",
                plurx_core::auth::TOKEN_IDLE_DAYS_MIN,
                plurx_core::auth::TOKEN_IDLE_DAYS_MAX
            )));
        }
    }
    let cluster_public_url = req
        .cluster_public_url
        .as_deref()
        .map(super::public_url::parse)
        .transpose()?;
    // `live_tv_owner_node_id` and `live_tv_fenced_owner` are legacy fields of
    // the single-owner model #537 replaced; both are accepted and ignored: the
    // owner is always this node's id and the attestation is never read.
    // Shipped Apple and Android clients send `live_tv_owner_node_id` with every
    // tuner-configuration save, beside real Live TV fields. No shipped client
    // sends `live_tv_fenced_owner`: both still define the change (`FencedOwner`
    // in LiveTvApi.kt, `.fencedOwner` in LiveTv.swift) but no production path
    // constructs it, so it stays accepted only so an older or third-party
    // client that does send it is not refused (pinned by
    // `live_tv_legacy_fenced_owner_attestation_is_still_accepted_and_ignored`).
    // Both still count as a Live TV save here, so a request carrying only them
    // (plus `live_tv_config_generation`) is a generation-CAS save that changes
    // nothing else and bumps the generation (pinned by
    // `live_tv_legacy_owner_metadata_never_requires_physical_fence_recovery`,
    // which saves the owner alone). Left as-is deliberately: narrowing the set
    // would change only what a lone legacy save does, and it would stop
    // requiring the generation for it.
    let live_tv_requested = req.live_tv_enabled.is_some()
        || req.live_tv_device_ipv4.is_some()
        || req.live_tv_owner_node_id.is_some()
        || req.live_tv_max_sessions.is_some()
        || req.live_tv_output_height.is_some()
        || req.live_tv_max_output_height.is_some()
        || req.live_tv_guide_source.is_some()
        || req.live_tv_xmltv_url.is_some()
        || req.live_tv_guide_hours.is_some()
        || req.live_tv_fenced_owner.is_some();
    if live_tv_requested && req.has_non_live_tv_update() {
        return Err(ApiError::BadRequest(
            "Live TV settings must be saved in a separate request so their generation CAS is atomic"
                .into(),
        ));
    }
    let live_tv_update = if live_tv_requested {
        let expected_generation = req.live_tv_config_generation.ok_or_else(|| {
            ApiError::Conflict(
                "live_tv_config_generation is required when changing Live TV settings".into(),
            )
        })?;
        let settings = state.store.settings_snapshot().await?;
        let current = crate::live_tv::LiveTvConfig::from_snapshot(&settings, &state.node_id);
        if expected_generation != current.generation {
            return Err(ApiError::Conflict(
                "Live TV settings changed on another node; reload and try again".into(),
            ));
        }
        let device_ipv4 = match req.live_tv_device_ipv4.as_deref() {
            Some(value) => {
                crate::live_tv::parse_device_ipv4(value).map_err(super::live_tv::api_error)?
            }
            None => current.device_ipv4,
        };
        // Kept in the response shape for older clients; never placement policy.
        let owner_node_id = state.node_id.clone();
        let guide_source = match req.live_tv_guide_source.as_deref() {
            Some(value) => crate::live_tv::GuideSource::parse(value).ok_or_else(|| {
                ApiError::BadRequest("guide source must be off, hdhomerun, or xmltv".into())
            })?,
            None => current.guide_source,
        };
        let xmltv_url = req
            .live_tv_xmltv_url
            .as_deref()
            .map(str::trim)
            .unwrap_or(&current.xmltv_url)
            .to_owned();
        let next_generation = current
            .generation
            .checked_add(1)
            .ok_or_else(|| ApiError::Conflict("Live TV settings generation is exhausted".into()))?;

        let candidate = crate::live_tv::LiveTvConfig {
            enabled: req.live_tv_enabled.unwrap_or(current.enabled),
            device_ipv4,
            owner_node_id,
            max_sessions: req.live_tv_max_sessions.unwrap_or(current.max_sessions),
            output_height: req.live_tv_output_height.unwrap_or(current.output_height),
            max_output_height: req
                .live_tv_max_output_height
                .unwrap_or(current.max_output_height),
            deinterlace_output: current.deinterlace_output,
            guide_source,
            xmltv_url,
            guide_hours: req.live_tv_guide_hours.unwrap_or(current.guide_hours),
            // Readiness runs against the still-current owner tuple. The CAS
            // publishes the increment only after every precondition passes.
            generation: current.generation,
        };
        candidate
            .validate_static()
            .map_err(super::live_tv::api_error)?;
        // Readiness is advisory. The replicated generation CAS fences old
        // operations; there is no permanent owner or physical power-off gate.
        let readiness_advisory = if req.live_tv_enabled == Some(true) {
            Some(super::live_tv::readiness_for_config(&state, &candidate, true).await)
        } else {
            None
        };
        if let Some(readiness) = readiness_advisory.as_ref().filter(|r| !r.ready) {
            tracing::warn!(
                admin_user_id = admin.0.id,
                generation = next_generation,
                unmet = readiness
                    .checks
                    .iter()
                    .filter(|check| !check.ready)
                    .map(|check| check.id)
                    .collect::<Vec<_>>()
                    .join(","),
                "Live TV enabled with unmet readiness checks; the operator was shown them and chose to proceed"
            );
        }
        let mut candidate = candidate;
        candidate.generation = next_generation;
        Some(PreparedLiveTvUpdate {
            expected_generation,
            candidate,
        })
    } else if req.live_tv_config_generation.is_some() {
        return Err(ApiError::BadRequest(
            "live_tv_config_generation is only valid with a Live TV setting".into(),
        ));
    } else {
        None
    };

    let live_tv_deinterlace_output = req
        .live_tv_deinterlace_output
        .as_deref()
        .map(|value| {
            crate::live_tv_delivery::LiveDeinterlaceOutput::parse(value).ok_or_else(|| {
                ApiError::BadRequest("live_tv_deinterlace_output must be 'field' or 'frame'".into())
            })
        })
        .transpose()?;

    if req
        .dv_disk_convert_parallel
        .is_some_and(|parallel| !(1..=8).contains(&parallel))
    {
        return Err(ApiError::BadRequest(
            "dv_disk_convert_parallel must be between 1 and 8".into(),
        ));
    }
    if req.subtitle_window_secs.is_some_and(|seconds| {
        !(plurx_core::store::MIN_SUBTITLE_WINDOW_SECS..=plurx_core::store::MAX_SUBTITLE_WINDOW_SECS)
            .contains(&seconds)
    }) {
        return Err(ApiError::BadRequest(format!(
            "subtitle_window_secs must be between {} and {}",
            plurx_core::store::MIN_SUBTITLE_WINDOW_SECS,
            plurx_core::store::MAX_SUBTITLE_WINDOW_SECS
        )));
    }
    let analysis_settings = if req.analysis_max_attempts.is_some()
        || req.analysis_lease_secs.is_some()
        || req.analysis_backoff_base_secs.is_some()
        || req.analysis_backoff_max_secs.is_some()
    {
        let current = state.store.settings_snapshot().await?;
        let selected = |requested: Option<i64>, key: &str, default: i64| {
            requested.unwrap_or_else(|| {
                current
                    .get(key)
                    .and_then(|value| value.trim().parse::<i64>().ok())
                    .unwrap_or(default)
            })
        };
        let max_attempts = selected(
            req.analysis_max_attempts,
            keys::ANALYSIS_MAX_ATTEMPTS,
            plurx_core::store::DEFAULT_ANALYSIS_MAX_ATTEMPTS,
        );
        let lease_secs = selected(
            req.analysis_lease_secs,
            keys::ANALYSIS_LEASE_SECS,
            plurx_core::store::DEFAULT_ANALYSIS_LEASE_SECS,
        );
        let backoff_base_secs = selected(
            req.analysis_backoff_base_secs,
            keys::ANALYSIS_BACKOFF_BASE_SECS,
            plurx_core::store::DEFAULT_ANALYSIS_BACKOFF_BASE_SECS,
        );
        let backoff_max_secs = selected(
            req.analysis_backoff_max_secs,
            keys::ANALYSIS_BACKOFF_MAX_SECS,
            plurx_core::store::DEFAULT_ANALYSIS_BACKOFF_MAX_SECS,
        );
        if !(1..=plurx_core::store::MAX_ANALYSIS_MAX_ATTEMPTS).contains(&max_attempts) {
            return Err(ApiError::BadRequest(format!(
                "analysis_max_attempts must be between 1 and {}",
                plurx_core::store::MAX_ANALYSIS_MAX_ATTEMPTS
            )));
        }
        if !(15..=plurx_core::store::MAX_ANALYSIS_LEASE_SECS).contains(&lease_secs) {
            return Err(ApiError::BadRequest(format!(
                "analysis_lease_secs must be between 15 and {}",
                plurx_core::store::MAX_ANALYSIS_LEASE_SECS
            )));
        }
        if !(1..=plurx_core::store::MAX_ANALYSIS_BACKOFF_BASE_SECS).contains(&backoff_base_secs) {
            return Err(ApiError::BadRequest(format!(
                "analysis_backoff_base_secs must be between 1 and {}",
                plurx_core::store::MAX_ANALYSIS_BACKOFF_BASE_SECS
            )));
        }
        if !(1..=plurx_core::store::MAX_ANALYSIS_BACKOFF_MAX_SECS).contains(&backoff_max_secs)
            || backoff_max_secs < backoff_base_secs
        {
            return Err(ApiError::BadRequest(format!(
                "analysis_backoff_max_secs must be between analysis_backoff_base_secs and {}",
                plurx_core::store::MAX_ANALYSIS_BACKOFF_MAX_SECS
            )));
        }
        let values = [
            (keys::ANALYSIS_MAX_ATTEMPTS, max_attempts.to_string()),
            (keys::ANALYSIS_LEASE_SECS, lease_secs.to_string()),
            (
                keys::ANALYSIS_BACKOFF_BASE_SECS,
                backoff_base_secs.to_string(),
            ),
            (
                keys::ANALYSIS_BACKOFF_MAX_SECS,
                backoff_max_secs.to_string(),
            ),
        ];
        Some(values)
    } else {
        None
    };
    let server_name = if let Some(name) = req.server_name.as_deref() {
        let name = name.trim();
        if name.is_empty() {
            return Err(ApiError::BadRequest("server_name must not be empty".into()));
        }
        Some(name)
    } else {
        None
    };
    if req.vod_reorder_frames.is_some_and(|v| !matches!(v, 0 | 2)) {
        return Err(ApiError::BadRequest(
            "vod_reorder_frames must be 0 or 2".into(),
        ));
    }
    let rate_control = match (&req.transcode_rate_mode, req.transcode_quality) {
        (None, None) => None,
        (Some(requested_mode), Some(quality)) => {
            // `null` is the explicit "use each family's default" request.
            let mode = requested_mode
                .as_deref()
                .map(|requested_mode| {
                    plurx_core::transcode::RateMode::parse(requested_mode).ok_or_else(|| {
                        ApiError::BadRequest(
                            "transcode_rate_mode must be bitrate, quality or null".into(),
                        )
                    })
                })
                .transpose()?;
            Some((mode, quality))
        }
        _ => {
            return Err(ApiError::BadRequest(
                "transcode_rate_mode and transcode_quality must be provided together".into(),
            ));
        }
    };
    let vod_working_set_bytes = match req.vod_working_set_bytes.as_deref() {
        None => None,
        Some(raw) if raw.trim().is_empty() => Some(None),
        Some(raw) => {
            let parsed: u64 = raw.trim().parse().map_err(|_| {
                ApiError::BadRequest("vod_working_set_bytes must be a number".into())
            })?;
            // A parsed zero is refused rather than stored: 0 means "not
            // configured" to the serving layer, and an operator who typed it
            // meant "no working set" — an answer this presentation cannot run
            // with. Offer the honest alternatives instead of silently keeping a
            // default (M3 handoff §6).
            if parsed == 0 {
                return Err(ApiError::BadRequest(
                    "vod_working_set_bytes cannot be 0: the smallest accepted working set is \
                     268435456 (256 MiB); disabling VOD refuses HLS playback and does not restore \
                     the removed live presentation"
                        .into(),
                ));
            }
            if parsed < 256 * 1024 * 1024 {
                return Err(ApiError::BadRequest(
                    "vod_working_set_bytes must be at least 268435456 (256 MiB)".into(),
                ));
            }
            Some(Some(parsed))
        }
    };
    let vod_block_budget_secs = match req.vod_block_budget_secs.as_deref() {
        None => None,
        Some(raw) if raw.trim().is_empty() => Some(None),
        Some(raw) => {
            let parsed: f64 = raw.trim().parse().map_err(|_| {
                ApiError::BadRequest("vod_block_budget_secs must be a number".into())
            })?;
            if !(1.0..=30.0).contains(&parsed) {
                return Err(ApiError::BadRequest(
                    "vod_block_budget_secs must be between 1 and 30".into(),
                ));
            }
            Some(Some(parsed))
        }
    };
    let vod_materialize_budget_secs = match req.vod_materialize_budget_secs.as_deref() {
        None => None,
        Some(raw) if raw.trim().is_empty() => Some(None),
        Some(raw) => {
            let parsed: f64 = raw.trim().parse().map_err(|_| {
                ApiError::BadRequest("vod_materialize_budget_secs must be a number".into())
            })?;
            if !(10.0..=300.0).contains(&parsed) {
                return Err(ApiError::BadRequest(
                    "vod_materialize_budget_secs must be between 10 and 300".into(),
                ));
            }
            Some(Some(parsed))
        }
    };
    let vod_blocked_get_cap = match req.vod_blocked_get_cap.as_deref() {
        None => None,
        Some(raw) if raw.trim().is_empty() => Some(None),
        Some(raw) => {
            let parsed: usize = raw.trim().parse().map_err(|_| {
                ApiError::BadRequest("vod_blocked_get_cap must be a whole number".into())
            })?;
            // Zero would refuse every blocked GET, so every seek past the
            // materialized run would answer 503 immediately — a setting that
            // reads like "no limit" and behaves like "no playback".
            if !(1..=4_096).contains(&parsed) {
                return Err(ApiError::BadRequest(
                    "vod_blocked_get_cap must be between 1 and 4096".into(),
                ));
            }
            Some(Some(parsed))
        }
    };
    // Encoder capacity. Both bounds accept zero, because both readers do, and
    // the bound a control writes must not be narrower than the bound its own
    // page can display.
    //
    // An earlier draft refused a zero software pool on the theory that
    // `try_admit_software` admits nothing against a budget of zero. It does
    // not: `SwPool::try_take` short-circuits the budget check while the pool
    // is empty, deliberately and with its own comment saying why — on a
    // two-core box every session is over budget, and refusing all of them
    // would turn the budget into a ban. A zero budget therefore degrades to
    // one saturating session at a time, which is a poor setting and not a
    // broken one. Refusing to write it had a worse consequence than the value
    // it was guarding against: the DTO reports a stored value verbatim and
    // the page sends the whole card on every save, so any node that already
    // held a zero could not save *any* streaming setting until an operator
    // noticed a control they had not touched.
    //
    // The ceilings are generous rather than derived from this node's CPU
    // count: a container's visible cores are not the operator's licence, and
    // a number that refuses to save is worse than one that is optimistic.
    // They are also wide enough that no value this DTO can plausibly report
    // is unsavable, which is the same rule as the floor.
    for (label, value) in [
        ("transcode_max_hw_sessions", req.transcode_max_hw_sessions),
        (
            "transcode_software_pool_threads",
            req.transcode_software_pool_threads,
        ),
    ] {
        if let Some(value) = value {
            if !(0..=1_024).contains(&value) {
                return Err(ApiError::BadRequest(format!(
                    "{label} must be between 0 and 1024"
                )));
            }
        }
    }
    // Per-root defaults/overrides are the primary capacity controls. Saves
    // never stop an active reader; lower limits apply as leases finish.
    let readers_range = crate::source_custody::capacity::READERS_RANGE;
    let reader_id = |id: &str| {
        !id.is_empty()
            && id.len() <= 64
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    let mut source_reader_values: Vec<(String, String)> = Vec::new();
    if let Some(value) = req.source_readers_per_root {
        if !readers_range.contains(&value) {
            return Err(ApiError::BadRequest(
                "source_readers_per_root must be between 1 and 16".into(),
            ));
        }
        source_reader_values.push((
            keys::JOB_SOURCE_READERS_PER_ROOT.to_owned(),
            value.to_string(),
        ));
    }
    let needs_root_inventory = req
        .source_readers_root_overrides
        .as_ref()
        .is_some_and(|overrides| overrides.values().any(|value| value.is_some()));
    let known_root_ids = if needs_root_inventory {
        Some(
            crate::source_custody::capacity::root_inventory(&state.store.list_libraries().await?)
                .into_iter()
                .map(|root| root.id)
                .collect::<std::collections::BTreeSet<_>>(),
        )
    } else {
        None
    };
    if let Some(overrides) = &req.source_readers_root_overrides {
        for (id, value) in overrides {
            let valid_id = crate::source_custody::capacity::valid_root_id(id);
            let exists = known_root_ids
                .as_ref()
                .is_some_and(|known| known.contains(id));
            if !valid_id
                || value.is_some_and(|value| !readers_range.contains(&value))
                || (value.is_some() && !exists)
            {
                return Err(ApiError::BadRequest(
                    "source_readers_root_overrides: ids must be canonical existing roots and values are 1-16 or null".into(),
                ));
            }
            source_reader_values.push((
                format!("{}{}", keys::JOB_ROOT_SOURCE_READERS_PREFIX, id),
                value.map(|value| value.to_string()).unwrap_or_default(),
            ));
        }
    }
    if let Some(overrides) = &req.storage_domain_source_readers {
        for (id, value) in overrides {
            if !reader_id(id) || value.is_some_and(|value| !readers_range.contains(&value)) {
                return Err(ApiError::BadRequest(
                    "storage_domain_source_readers: ids are 1-64 of [A-Za-z0-9._-] and values are 1-16 or null".into(),
                ));
            }
            source_reader_values.push((
                format!("{}{}", keys::JOB_DOMAIN_SOURCE_READERS_PREFIX, id),
                value.map(|value| value.to_string()).unwrap_or_default(),
            ));
        }
    }
    if source_reader_values.len() > 256 {
        return Err(ApiError::BadRequest(
            "at most 256 source reader limits per save".into(),
        ));
    }
    let stream_readrate = if let Some(raw) = req.stream_readrate.as_deref() {
        let parsed: f64 = raw
            .trim()
            .parse()
            .map_err(|_| ApiError::BadRequest("stream_readrate must be a number".into()))?;
        if !(0.0..=1000.0).contains(&parsed) {
            return Err(ApiError::BadRequest(
                "stream_readrate must be between 0 and 1000".into(),
            ));
        }
        if parsed > 0.0 && parsed < 1.0 {
            return Err(ApiError::BadRequest(
                "stream_readrate below 1.0 cannot keep up with playback; use 0 to disable pacing"
                    .into(),
            ));
        }
        Some(parsed)
    } else {
        None
    };
    // HLS pacing. Same "store only what the streamer can act on" rule as the
    // remux rate, with per-key bounds: a rate below real time cannot keep up
    // by construction, a burst is seconds of content (an hour of it is not a
    // burst), and the ahead-window is what stops a 4K session filling the
    // disk — an enormous one is the same as none, so say so rather than
    // silently accept it.
    let mut hls_settings = Vec::with_capacity(5);
    for (key, label, value, max) in [
        (
            keys::HLS_READRATE,
            "hls_readrate",
            req.hls_readrate.as_deref(),
            1000.0,
        ),
        (
            keys::HLS_BURST_SECS,
            "hls_burst_secs",
            req.hls_burst_secs.as_deref(),
            600.0,
        ),
        (
            keys::HLS_AHEAD_MAX_SECS,
            "hls_ahead_max_secs",
            req.hls_ahead_max_secs.as_deref(),
            3600.0,
        ),
        (
            keys::HLS_AHEAD_MAX_BYTES,
            "hls_ahead_max_bytes",
            req.hls_ahead_max_bytes.as_deref(),
            1024.0 * 1024.0 * 1024.0 * 1024.0,
        ),
        (
            keys::HLS_SCRATCH_MAX_BYTES,
            "hls_scratch_max_bytes",
            req.hls_scratch_max_bytes.as_deref(),
            1024.0 * 1024.0 * 1024.0 * 1024.0,
        ),
    ] {
        let Some(raw) = value else { continue };
        let parsed: f64 = raw
            .trim()
            .parse()
            .map_err(|_| ApiError::BadRequest(format!("{label} must be a number")))?;
        if !(0.0..=max).contains(&parsed) {
            return Err(ApiError::BadRequest(format!(
                "{label} must be between 0 and {max:.0}"
            )));
        }
        if key == keys::HLS_READRATE && parsed > 0.0 && parsed < 1.0 {
            return Err(ApiError::BadRequest(
                "hls_readrate below 1.0 cannot keep up with playback; use 0 to disable pacing"
                    .into(),
            ));
        }
        hls_settings.push((key, parsed));
    }
    let job_settings = [
        (
            keys::JOB_PROBE_RETRY_MINS,
            "probe_retry_mins",
            req.probe_retry_mins,
        ),
        (
            keys::JOB_ARTWORK_RETRY_MINS,
            "artwork_retry_mins",
            req.artwork_retry_mins,
        ),
        (
            keys::JOB_TRANSCODE_CLEANUP_MINS,
            "transcode_cleanup_mins",
            req.transcode_cleanup_mins,
        ),
        (
            keys::JOB_CACHE_PRODUCE_MINS,
            "cache_produce_mins",
            req.cache_produce_mins,
        ),
        (keys::VOD_INDEX_MINS, "vod_index_mins", req.vod_index_mins),
    ];
    for (_, label, value) in job_settings {
        if value.is_some_and(|value| value < 0 || (value > 0 && value < 15)) {
            return Err(ApiError::BadRequest(format!(
                "{label} must be 0 (off) or at least 15 minutes"
            )));
        }
    }
    // Analysis has one stop: Activity's pause of the analysis group. The
    // discovery cadence is only how often to look for new files.
    if req.vod_index_mins.is_some_and(|mins| mins < 15) {
        return Err(ApiError::BadRequest(
            "vod_index_mins must be at least 15 minutes; pause analysis in Activity".into(),
        ));
    }
    if req.vod_output_preparation.as_deref().is_some_and(|mode| {
        ![
            crate::vodserve::OutputPreparation::OFF,
            crate::vodserve::OutputPreparation::COPY,
            crate::vodserve::OutputPreparation::COPY_AND_ENCODED,
        ]
        .contains(&mode.trim())
    }) {
        return Err(ApiError::BadRequest(
            "vod_output_preparation must be off, copy or copy_and_encoded".into(),
        ));
    }
    if req
        .cache_max_gb
        .is_some_and(|gb| !(0..=10_240).contains(&gb))
    {
        return Err(ApiError::BadRequest(
            "cache_max_gb must be between 0 (off) and 10240".into(),
        ));
    }
    if req
        .telemetry_retain_days
        .is_some_and(|days| !(0..=3650).contains(&days))
    {
        return Err(ApiError::BadRequest(
            "telemetry_retain_days must be between 0 (off) and 3650".into(),
        ));
    }
    let offline_gb_settings = [
        (keys::OFFLINE_MAX_GB, "offline_max_gb", req.offline_max_gb),
        (
            keys::OFFLINE_MAX_GB_PER_USER,
            "offline_max_gb_per_user",
            req.offline_max_gb_per_user,
        ),
    ];
    for (_, label, value) in offline_gb_settings {
        if value.is_some_and(|gb| !(0..=10_240).contains(&gb)) {
            return Err(ApiError::BadRequest(format!(
                "{label} must be between 0 (disables offline admission) and 10240"
            )));
        }
    }
    if req
        .offline_max_rows_per_user
        .is_some_and(|rows| !(0..=10_000).contains(&rows))
    {
        return Err(ApiError::BadRequest(
            "offline_max_rows_per_user must be between 0 (disables offline admission) and 10000"
                .into(),
        ));
    }

    // Cluster enable preferences always persist; fleet readiness is advisory.
    // The behavior probe may persist the effective encoder mode. Run it before
    // every ordinary store write so Busy/probe refusal also leaves the rest of
    // this request untouched.
    if let Some((mode, quality)) = rate_control {
        match state
            .transcode
            .apply_rate_control_settings(mode, quality)
            .await
        {
            Ok(()) => {}
            Err(crate::transcode::ApplyRateControlError::Store(error)) => {
                return Err(error.into())
            }
            Err(crate::transcode::ApplyRateControlError::Busy) => {
                return Err(ApiError::Conflict(
                    "rate-control validation deferred while playback, offline/speculative encoding, or encoder capacity is active; retry after the node is idle".into(),
                ))
            }
        }
    }
    if let Some(frames) = req.vod_reorder_frames {
        state
            .store
            .put_setting(keys::VOD_REORDER_FRAMES, &frames.to_string())
            .await?;
    }
    if let Some(values) = &analysis_settings {
        let borrowed = values
            .iter()
            .map(|(key, value)| (*key, value.as_str()))
            .collect::<Vec<_>>();
        state.store.put_settings(&borrowed).await?;
    }
    if let Some(update) = &live_tv_update {
        let candidate = &update.candidate;
        let values = live_tv_setting_values(candidate);
        let borrowed = values
            .iter()
            .map(|(key, value)| (*key, value.as_str()))
            .collect::<Vec<_>>();
        let updated = state
            .store
            .put_settings_if_generation(
                keys::LIVE_TV_CONFIG_GENERATION,
                update.expected_generation,
                &borrowed,
            )
            .await?;
        if !updated {
            return Err(ApiError::Conflict(
                "Live TV settings changed concurrently; reload and try again".into(),
            ));
        }
        state.live_tv.observe_config(candidate);
    }
    if let Some(seconds) = req.subtitle_window_secs {
        state
            .store
            .put_setting(keys::SUBTITLE_WINDOW_SECS, &seconds.to_string())
            .await?;
    }
    if let Some(on) = req.subtitle_stored_sources {
        state
            .store
            .put_setting(keys::SUBTITLE_STORED_SOURCES, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(on) = req.subtitle_cluster_sources {
        state
            .store
            .put_setting(keys::SUBTITLE_CLUSTER_SOURCES, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(on) = req.subtitle_backfill {
        state
            .store
            .put_setting(keys::SUBTITLE_BACKFILL, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(on) = req.chapter_thumbnails {
        state
            .store
            .put_setting(keys::CHAPTER_THUMBNAILS, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(on) = req.scrub_previews {
        state
            .store
            .put_setting(keys::SCRUB_PREVIEWS, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(name) = server_name {
        state.store.put_setting(keys::SERVER_NAME, name).await?;
    }
    let pairs: [(&str, &Option<String>); 8] = [
        (keys::TMDB_API_KEY, &req.tmdb_api_key),
        (keys::OMDB_API_KEY, &req.omdb_api_key),
        (keys::TRAKT_CLIENT_ID, &req.trakt_client_id),
        (keys::TRAKT_CLIENT_SECRET, &req.trakt_client_secret),
        (keys::MONARR_URL, &req.monarr_url),
        (keys::MONARR_API_KEY, &req.monarr_api_key),
        (keys::AUDIO_LANG, &req.default_audio_lang),
        (keys::SUB_LANG, &req.default_sub_lang),
    ];
    for (key, value) in pairs {
        if let Some(value) = value {
            // The Curator URL is canonicalized on the way in, not at each use
            // site: a bare `Curator:7676` or `host.docker.internal` is what a
            // person types, and reqwest answers a schemeless address with
            // "builder error" — a message about our HTTP client rather than
            // about their setting. Storing the completed form means every
            // consumer agrees on it and the settings screen shows back
            // exactly what plurx will dial.
            let value = if key == keys::MONARR_URL {
                super::comingsoon::normalize_monarr_url(value)
            } else {
                value.trim().to_owned()
            };
            state.store.put_setting(key, &value).await?;
        }
    }
    if req.monarr_url.is_some() || req.monarr_api_key.is_some() {
        // The drain caches the pair for 60 s. A write here is seen at once
        // only if this node holds the `watched:outbox` lease; the owner, when
        // it is another node, sees it within its 60 s refresh.
        state.watched.settings_changed();
    }
    if let Some(on) = req.monarr_watched_sync {
        // A change also rotates every binge holder ref (the setting epoch is
        // in each one), in the same write.
        plurxd_app::binge::put_watch_sync(state.store.as_ref(), on).await?;
    }
    if let Some(on) = req.dv_disk_keep_original {
        state
            .store
            .put_setting(
                keys::LIBRARY_DV_DISK_KEEP_ORIGINAL,
                if on { "1" } else { "0" },
            )
            .await?;
    }
    if let Some(parallel) = req.dv_disk_convert_parallel {
        state
            .store
            .put_setting(
                keys::LIBRARY_DV_DISK_CONVERT_PARALLEL,
                &parallel.to_string(),
            )
            .await?;
    }
    // Preserve the shared setting for older binaries during a rolling
    // upgrade. New local sessions do not consult it; GET reports their actual
    // unconditional sliding shape. No migration rewrites operator settings.
    if let Some(on) = req.hls_typeless_sliding {
        state
            .store
            .put_setting(keys::HLS_TYPELESS_SLIDING, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(on) = req.vod_presentation {
        state
            .store
            .put_setting(keys::VOD_PRESENTATION, if on { "1" } else { "0" })
            .await?;
    }
    // Deliberately no readiness lookup for any of these. The Developer card
    // is advice; an administrator's explicit choice is the authority, and a
    // switch that consulted readiness would be a gate wearing a card's
    // clothes.
    if let Some(on) = req.dvr_enabled {
        state
            .store
            .put_setting(keys::DVR_ENABLED, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(root) = &req.dvr_root {
        state.store.put_setting(keys::DVR_ROOT, root.trim()).await?;
    }
    if let Some(value) = req.dvr_free_floor_gb {
        state
            .store
            .put_setting(
                keys::DVR_FREE_FLOOR_GB,
                &value.clamp(0, 1_000_000).to_string(),
            )
            .await?;
    }
    if let Some(value) = req.dvr_tuner_reserve {
        state
            .store
            .put_setting(keys::DVR_TUNER_RESERVE, &value.min(4).to_string())
            .await?;
    }
    if let Some(value) = req.dvr_pad_start_s {
        state
            .store
            .put_setting(
                keys::DVR_PAD_START_S,
                &value.clamp(0, plurx_core::dvr::DVR_PAD_MAX_S).to_string(),
            )
            .await?;
    }
    if let Some(value) = req.dvr_pad_end_s {
        state
            .store
            .put_setting(
                keys::DVR_PAD_END_S,
                &value.clamp(0, plurx_core::dvr::DVR_PAD_MAX_S).to_string(),
            )
            .await?;
    }
    if let Some(value) = req.dvr_reminder_lead_s {
        state
            .store
            .put_setting(
                keys::DVR_REMINDER_LEAD_S,
                &value.clamp(0, plurx_core::dvr::DVR_LEAD_MAX_S).to_string(),
            )
            .await?;
    }
    if let Some(url) = &req.dvr_webhook_url {
        state
            .store
            .put_setting(keys::DVR_WEBHOOK_URL, url.trim())
            .await?;
    }
    if let Some(destination) = &req.backup_destination {
        let destination = destination.trim();
        if !destination.is_empty() && !std::path::Path::new(destination).is_absolute() {
            return Err(ApiError::BadRequest(
                "backup.destination must be empty or an absolute directory".to_owned(),
            ));
        }
        state
            .store
            .put_setting(keys::BACKUP_DESTINATION, destination)
            .await?;
    }
    if let Some(schedule) = &req.backup_schedule_utc {
        if crate::backup::parse_schedule_minute(schedule).is_none() {
            return Err(ApiError::BadRequest(
                "backup.schedule_utc must be HH:MM in UTC".to_owned(),
            ));
        }
        state
            .store
            .put_setting(keys::BACKUP_SCHEDULE_UTC, schedule.trim())
            .await?;
    }
    if let Some(keep) = req.backup_keep {
        if !(1..=365).contains(&keep) {
            return Err(ApiError::BadRequest(
                "backup.keep must be between 1 and 365".to_owned(),
            ));
        }
        state
            .store
            .put_setting(keys::BACKUP_KEEP, &keep.to_string())
            .await?;
    }
    if let Some(on) = req.library_channel_subject_matching_enabled {
        state
            .store
            .put_setting(
                super::channel_subjects::ENABLE_KEY,
                if on { "1" } else { "0" },
            )
            .await?;
    }
    if let Some(on) = req.jellyfin_compatibility_enabled {
        state.store.set_jellyfin_compatibility(on).await?;
    }
    if let Some(on) = req.library_channels_enabled {
        // Deliberately no readiness lookup here. The Developer card is advice;
        // an administrator's explicit choice is the authority.
        state
            .store
            .put_setting(keys::LIBRARY_CHANNELS_ENABLED, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(on) = req.vod_live_recovery {
        state
            .store
            .put_setting(keys::VOD_LIVE_RECOVERY, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(on) = req.playback_control_protocol_v1 {
        state
            .store
            .put_setting(
                keys::PLAYBACK_CONTROL_PROTOCOL_V1,
                if on { "1" } else { "0" },
            )
            .await?;
    }
    if let Some(on) = req.prepared_quality_handoff {
        if !on {
            // Wake any long-running prime before waiting for the transition's
            // write side. Tokio's fair lock then keeps later candidates behind
            // this save while current owners transfer to exact cleanup.
            super::hls::cancel_prepared_handoff_work();
        }
        let _transition = super::hls::prepared_handoff_write_guard().await;
        state
            .store
            .put_setting(keys::PREPARED_QUALITY_HANDOFF, if on { "1" } else { "0" })
            .await?;
        if !on {
            // Advisory readiness never rewrites this choice. Turning the
            // choice off is nevertheless an explicit lifecycle command: no
            // detached candidate may reserve after this write, and every
            // unswitched successor is settled before the transition reopens.
            super::hls::abort_disabled_prepared_handoffs().await;
        }
    }
    if let Some(on) = req.automatic_decoder_recovery {
        state
            .store
            .put_setting(keys::AUTOMATIC_DECODER_RECOVERY, if on { "1" } else { "0" })
            .await?;
        state.transcode.set_automatic_decoder_recovery(on);
    }
    if let Some(on) = req.macos_video_processing_enabled {
        // Runtime capability and external qualification are advisory facts.
        // A pending/unavailable observation never refuses or rewrites Save.
        state
            .transcode
            .apply_macos_video_processing_setting(on)
            .await?;
    }
    if let Some(on) = req.macos_hevc_output_enabled {
        // The independent operator choice is accepted with every readiness state.
        state.transcode.apply_macos_hevc_output_setting(on).await?;
    }
    if let Some(on) = req.hevc_unverified_copy {
        // The saved preference is authoritative. No readiness condition is
        // consulted here.
        state
            .store
            .put_setting(keys::HEVC_UNVERIFIED_COPY, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(on) = req.decoder_health_qualified_artifacts {
        state
            .store
            .put_setting(
                keys::DECODER_HEALTH_QUALIFIED_ARTIFACTS,
                if on { "1" } else { "0" },
            )
            .await?;
        // Stored, and deliberately not applied here. This value is part of
        // covered paths' cache keys, so applying it to a live node could move
        // an affected key space under work already running. The response
        // reports the stored request and the published answer separately, so
        // the operator sees that a restart is owed rather than being told the
        // change is in force.
    }
    if let Some(on) = req.pgs_overlay {
        state
            .store
            .put_setting(keys::PGS_OVERLAY, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(on) = req.dolby_vision_convert {
        state
            .store
            .put_setting(keys::DV_CONVERT, if on { "1" } else { "0" })
            .await?;
    }
    // Persist requested preferences even while backend qualification is missing.
    // Runtime routing remains unchanged until a qualified implementation lands.
    if let Some(on) = req.dolby_vision_display_target {
        state
            .store
            .put_setting(keys::DV_DISPLAY_TARGET, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(on) = req.dolby_vision_hdr_processing {
        state
            .store
            .put_setting(keys::DV_HDR_PROCESSING, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(on) = req.dolby_vision_fel_reencode {
        state
            .store
            .put_setting(keys::DV_FEL_REENCODE, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(on) = req.dolby_vision_refit_web {
        state
            .store
            .put_setting(keys::DV_REFIT_WEB, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(on) = req.dolby_vision_refit_apple {
        state
            .store
            .put_setting(keys::DV_REFIT_APPLE, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(on) = req.dolby_vision_refit_android {
        state
            .store
            .put_setting(keys::DV_REFIT_ANDROID, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(on) = req.dolby_vision_refit_linux {
        state
            .store
            .put_setting(keys::DV_REFIT_LINUX, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(output) = live_tv_deinterlace_output {
        state
            .store
            .put_setting(keys::LIVE_TV_DEINTERLACE_OUTPUT, output.as_str())
            .await?;
    }
    if let Some(on) = req.sharing_enabled {
        state
            .store
            .put_setting(keys::SHARING_ENABLED, if on { "1" } else { "0" })
            .await?;
        // Off ends this node's bodies now; on wakes the idle listener and
        // claim loops now. Other nodes see either write on their next poll.
        state.sharing.enablement_written(on);
    }
    if let Some(on) = req.bounded_replica_reads {
        state
            .store
            .put_setting(keys::BOUNDED_REPLICA_READS, if on { "1" } else { "0" })
            .await?;
    }
    if let Some(value) = vod_working_set_bytes {
        // Empty resets to the built-in default — this is the one numeric
        // setting that refuses 0, so it needs an explicit way back.
        let value = value.map(|parsed| parsed.to_string()).unwrap_or_default();
        state
            .store
            .put_setting(keys::VOD_WORKING_SET_BYTES, &value)
            .await?;
    }
    if let Some(value) = vod_block_budget_secs {
        let value = value.map(|parsed| parsed.to_string()).unwrap_or_default();
        state
            .store
            .put_setting(keys::VOD_BLOCK_BUDGET_SECS, &value)
            .await?;
    }
    if let Some(value) = vod_materialize_budget_secs {
        let value = value.map(|parsed| parsed.to_string()).unwrap_or_default();
        state
            .store
            .put_setting(keys::VOD_MATERIALIZE_BUDGET_SECS, &value)
            .await?;
    }
    if let Some(value) = vod_blocked_get_cap {
        let value = value.map(|parsed| parsed.to_string()).unwrap_or_default();
        state
            .store
            .put_setting(keys::VOD_BLOCKED_GET_CAP, &value)
            .await?;
    }
    if let Some(on) = req.cluster_media_pool_enabled {
        state
            .store
            .put_setting(keys::CLUSTER_MEDIA_POOL_ENABLED, if on { "1" } else { "0" })
            .await?;
        if !on {
            state
                .store
                .put_setting(keys::CLUSTER_SESSION_TAKEOVER_ENABLED, "0")
                .await?;
        }
    }
    if let Some(on) = req.cluster_session_takeover_enabled {
        state
            .store
            .put_setting(
                keys::CLUSTER_SESSION_TAKEOVER_ENABLED,
                if on { "1" } else { "0" },
            )
            .await?;
    }
    if req.cluster_media_pool_enabled.is_some() || req.cluster_session_takeover_enabled.is_some() {
        // The takeover loop holds its last proved answer; drop it here and
        // wake the loop now. Every other node sees the save once it applies
        // the entry: its replica's switches then disagree with what it holds.
        crate::media_sessions::takeover_settings_changed();
    }
    if let Some(mode) = &req.vod_output_preparation {
        let mode = crate::vodserve::OutputPreparation::parse(Some(mode)).as_str();
        state
            .store
            .put_setting(keys::VOD_OUTPUT_PREPARATION, mode)
            .await?;
    }
    if let Some(enabled) = req.cluster_present_nodes {
        state
            .store
            .put_setting(keys::CLUSTER_PRESENT_NODES, if enabled { "1" } else { "0" })
            .await?;
    }
    if let Some(url) = &cluster_public_url {
        state
            .store
            .put_setting(keys::CLUSTER_PUBLIC_URL, url)
            .await?;
    }
    if let Some(enabled) = req.cluster_clock_guard_enforced {
        state
            .store
            .put_setting(
                keys::CLUSTER_CLOCK_GUARD_ENFORCED,
                if enabled { "1" } else { "0" },
            )
            .await?;
        // Apply on this node now; every other node picks the replicated value
        // up on its next enforcement look after it applies the save
        // (`clock_offset::follow_stored_enforcement`).
        state.cluster.clock().set_enforced(enabled);
    }
    if let Some(mode) = &req.sub_mode {
        // Normalize through the parser so only valid modes are stored.
        let mode = plurx_core::tracks::SubMode::parse(mode.trim()).as_str();
        state.store.put_setting(keys::SUB_MODE, mode).await?;
    }
    if let Some(parsed) = stream_readrate {
        state
            .store
            .put_setting(keys::STREAM_READRATE, &parsed.to_string())
            .await?;
    }
    for (key, parsed) in hls_settings {
        state.store.put_setting(key, &parsed.to_string()).await?;
    }
    // Job intervals: 0 = off, otherwise a floor of 15 minutes, matching the
    // per-library schedule. The scheduler ticks once a minute, so anything
    // shorter would be a lie dressed as a setting.
    for (key, _, value) in job_settings {
        if let Some(value) = value {
            state.store.put_setting(key, &value.to_string()).await?;
        }
    }
    if let Some(gb) = req.cache_max_gb {
        // Ten terabytes is not a policy so much as a typo guard: the field is
        // in gigabytes, and somebody entering bytes would set a budget no disk
        // can reach — which reads as eviction being broken.
        state
            .store
            .put_setting(keys::CACHE_MAX_GB, &gb.to_string())
            .await?;
    }
    if let Some(days) = req.telemetry_retain_days {
        state
            .store
            .put_setting(keys::TELEMETRY_RETAIN_DAYS, &days.to_string())
            .await?;
    }
    if req.telemetry_retain_days.is_some() {
        crate::telemetry::invalidate_settings(&state.store);
    }
    if let Some(enabled) = req.playback_display_mode_match {
        state
            .store
            .put_setting(
                keys::PLAYBACK_DISPLAY_MODE_MATCH,
                if enabled { "1" } else { "0" },
            )
            .await?;
    }
    // Keep the ordinary offline-card values in one transaction. Disabling is
    // intentionally excluded from that batch: the manager commits the switch
    // and every active claim's publication fence at one linearization point.
    let mut offline_values: Vec<(&'static str, String)> = Vec::with_capacity(4);
    for (key, _, value) in offline_gb_settings {
        if let Some(gb) = value {
            offline_values.push((key, gb.to_string()));
        }
    }
    if let Some(rows) = req.offline_max_rows_per_user {
        offline_values.push((keys::OFFLINE_MAX_ROWS_PER_USER, rows.to_string()));
    }
    if let Some(on) = req.offline_enabled {
        if on {
            offline_values.push((keys::OFFLINE_ENABLED, "1".to_owned()));
        } else {
            // The manager serializes this write with claim registration and
            // refuses the settings update if any active claim cannot first be
            // durably fenced. A disabled response therefore cannot leave a
            // producer able to publish under its old generation.
            state.offline.disable().await?;
        }
    }
    if !offline_values.is_empty() {
        let borrowed = offline_values
            .iter()
            .map(|(key, value)| (*key, value.as_str()))
            .collect::<Vec<_>>();
        state.store.put_settings(&borrowed).await?;
    }
    let capacity_values = if req.transcode_max_hw_sessions.is_some()
        || req.transcode_software_pool_threads.is_some()
    {
        plurx_core::resource_settings::legacy_capacity_patch(
            &state.store.settings_snapshot().await?,
            req.transcode_max_hw_sessions,
            req.transcode_software_pool_threads,
            crate::admission::DEFAULT_MAX_HW_SESSIONS as i64,
            crate::admission::software_budget() as i64,
        )
    } else {
        Vec::new()
    };
    if !capacity_values.is_empty() {
        let borrowed = capacity_values
            .iter()
            .map(|(key, value)| (*key, value.as_str()))
            .collect::<Vec<_>>();
        state.store.put_settings(&borrowed).await?;
    }
    if !source_reader_values.is_empty() {
        let borrowed = source_reader_values
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect::<Vec<_>>();
        state.store.put_settings(&borrowed).await?;
    }
    if let Some(on) = req.scan_on_startup {
        state
            .store
            .put_setting(keys::JOB_SCAN_ON_STARTUP, if on { "1" } else { "0" })
            .await?;
    }
    if req.auth_token_expiry.is_some() || req.auth_token_idle_days.is_some() {
        let proof_revocation =
            super::internal_auth_revocation::ClusterCacheRevocation::begin_token_policy(&state)
                .await?;
        let mut values: Vec<(&str, String)> = Vec::new();
        if let Some(days) = req.auth_token_idle_days {
            values.push((keys::AUTH_TOKEN_IDLE_DAYS, days.to_string()));
        }
        if let Some(on) = req.auth_token_expiry {
            // Off -> on restarts the clock in the same write that flips the
            // switch: every device's idle window then starts now, so turning
            // expiry on signs nobody out on the spot. On -> on leaves it.
            let settings = state.store.settings_snapshot().await?;
            let was_on = plurx_core::store::stored_switch(
                settings
                    .get(keys::AUTH_TOKEN_EXPIRY_ENABLED)
                    .map(String::as_str),
                true,
            );
            let clock_started = settings.contains_key(keys::AUTH_TOKEN_EXPIRY_SINCE);
            if on && (!was_on || !clock_started) {
                values.push((
                    keys::AUTH_TOKEN_EXPIRY_SINCE,
                    super::users::unix_now().to_string(),
                ));
            }
            values.push((
                keys::AUTH_TOKEN_EXPIRY_ENABLED,
                if on { "1" } else { "0" }.to_owned(),
            ));
            tracing::info!(on, "sign-in expiry");
        }
        let borrowed = values
            .iter()
            .map(|(key, value)| (*key, value.as_str()))
            .collect::<Vec<_>>();
        let changed = state
            .store
            .put_auth_token_policy(&borrowed, proof_revocation.mutation_claim())
            .await?;
        proof_revocation.finish(&state).await?;
        if !changed {
            return Err(ApiError::Conflict(
                "token policy lost its cache-revocation exclusion; retry the request".to_owned(),
            ));
        }
    }
    if let Some(on) = req.cinema_remote_invitations {
        // Readiness never rejects or rewrites the administrator's choice.
        state
            .store
            .put_setting("cinema.remote_invitations", if on { "1" } else { "0" })
            .await?;
    }
    if let Some(on) = req.cinema_remote_control {
        state
            .store
            .put_setting(super::remote::FEATURE_KEY, if on { "1" } else { "0" })
            .await?;
        if !on {
            state.remote.disable();
        }
    }
    if let Some(on) = req.genre_backfill {
        // Arming rewinds the cursor. A pass that finished left it at 0 and
        // disarmed itself, so this normally changes nothing; it matters for
        // the operator who disarms a run half way and arms it again later,
        // expecting the titles it already failed on to be retried rather than
        // skipped forever because the cursor is past them.
        if on {
            state
                .store
                .put_setting(keys::GENRE_BACKFILL_CURSOR, "0")
                .await?;
        }
        state
            .store
            .put_setting(keys::GENRE_BACKFILL, if on { "1" } else { "0" })
            .await?;
        tracing::info!(armed = on, "genre backfill");
    }
    Ok(Json(
        settings_dto(&state, SettingsDtoSource::Authority).await?,
    ))
}

/// GET /api/v1/scan/status — per-library scan status (keyed by library id).
/// Any authenticated user may look; scans aren't a secret, but strangers
/// shouldn't see filesystem paths in problem messages.
pub async fn scan_status(
    _user: AuthUser,
    State(state): State<AppState>,
) -> Json<HashMap<i64, ScanStatus>> {
    Json(state.jobs.all_statuses().await)
}

/// One thing the server is doing right now. Deliberately generic — future
/// task kinds (file moves, renames, backups) reuse the same shape and the
/// same global indicator in every client.
#[derive(Serialize)]
pub struct Activity {
    /// Machine-readable kind: scan, enrich, stream, or offline work.
    pub kind: &'static str,
    /// Short human label, e.g. "Scanning Movies".
    pub label: String,
    /// Optional detail, e.g. "412 of 3801 files".
    pub detail: Option<String>,
    /// 0–100 when a meaningful percentage exists.
    pub percent: Option<u8>,
    /// How many viewers or jobs a summary row stands for, so a client can add
    /// rows up without reading its label. Absent on rows about one thing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
}

/// Result of the optional clustered half of an activity read. Ordinary
/// SQLite and never-joined installs never construct this work, while an
/// opted-in cluster keeps transport failures as data instead of turning the
/// whole page into an error.
enum PeerActivityRead {
    LocalOnly,
    Peers(SharedPeerActivity),
    DirectoryUnavailable,
}

#[derive(Serialize)]
struct ActivityNodeStatus {
    #[serde(skip_serializing_if = "Option::is_none")]
    node_id: Option<String>,
    status: &'static str,
}

#[derive(Serialize)]
struct ClusterDelivery {
    vod_observation: Option<crate::vodserve::VodActivityObservation>,
    method: String,
    presentation: Option<String>,
    user: String,
    file_id: i64,
    item_id: i64,
    title: String,
    started_unix: i64,
    idle_seconds: u64,
    session_id: Option<String>,
    /// See [`Delivery::stop_kind`]; `node_id` is where the stop goes.
    stop_kind: Option<&'static str>,
    stop_id: Option<String>,
    delivered_bytes: Option<i64>,
    delivered_bps: Option<i64>,
    node_id: String,
    #[serde(flatten)]
    viewer: super::internal_activity::DeliveryViewer,
    /// Viewer's node, worker and path; empty from a peer that predates them.
    #[serde(flatten)]
    route: super::internal_activity::ActivityRoute,
    /// See [`Delivery::shared`].
    #[serde(skip_serializing_if = "Option::is_none")]
    shared: Option<SharedPlayback>,
}

impl ClusterDelivery {
    fn local(delivery: Delivery, node_id: &str) -> Self {
        Self {
            vod_observation: delivery.vod_observation,
            method: delivery.method.to_owned(),
            presentation: delivery.presentation.map(str::to_owned),
            user: delivery.user,
            file_id: delivery.file_id,
            item_id: delivery.item_id,
            title: delivery.title,
            started_unix: delivery.started_unix,
            idle_seconds: delivery.idle_seconds,
            session_id: delivery.session_id,
            stop_kind: delivery.stop_kind,
            stop_id: delivery.stop_id,
            delivered_bytes: delivery.delivered_bytes,
            delivered_bps: delivery.delivered_bps,
            node_id: node_id.to_owned(),
            viewer: delivery.viewer,
            route: delivery.route,
            shared: delivery.shared,
        }
    }

    fn peer(delivery: ActivityDelivery, node_id: String) -> Self {
        // A peer's session rows stop by their one-way session id, as local
        // ones do; a sessionless row carries its own handle (or none, from a
        // peer that predates it, which then offers no Stop).
        let (stop_kind, stop_id) = match (&delivery.shared, &delivery.stop_id, &delivery.session_id)
        {
            (Some(shared), _, _) => (Some("shared"), Some(shared.stop_id.clone())),
            (None, Some(stop_id), _) => (Some("direct"), Some(stop_id.clone())),
            (None, None, Some(session_id)) => (Some("session"), Some(session_id.clone())),
            (None, None, None) => (None, None),
        };
        let (file_id, item_id) = delivery
            .shared
            .as_ref()
            .map_or((delivery.file_id, delivery.item_id), |shared| {
                (shared.file_id, shared.item_id)
            });
        Self {
            stop_kind,
            stop_id,
            vod_observation: delivery.vod_observation,
            method: delivery.method,
            presentation: delivery.presentation,
            user: delivery.user,
            file_id,
            item_id,
            title: delivery.title,
            started_unix: delivery.started_unix,
            idle_seconds: delivery.idle_seconds,
            session_id: delivery.session_id,
            delivered_bytes: delivery.delivered_bytes,
            delivered_bps: delivery.delivered_bps,
            node_id,
            viewer: delivery.viewer,
            route: delivery.route,
            shared: delivery.shared,
        }
    }
}

/// The roster's machine names, for a reader allowed to see them.
///
/// Admin-only, matching `GET /api/v1/cluster/nodes`: machine names are an
/// operator fact, and a page must not become the one place an ordinary
/// household member can read the fleet's hostnames. A household member keeps
/// the node id they are already shown.
///
/// `permitted` is the caller's own proof, not a second gate. A route that
/// already extracted `AdminUser` passes `true`; a route open to any signed-in
/// household member passes the reader's admin flag and gets an empty map for
/// everyone else.
///
/// A roster read that fails costs the page its labels, never the page.
pub(super) async fn node_hostnames(state: &AppState, permitted: bool) -> BTreeMap<String, String> {
    if !permitted {
        return BTreeMap::new();
    }
    match state.cluster.node_names().await {
        Ok(hostnames) => hostnames,
        Err(error) => {
            tracing::warn!(?error, "roster machine names unavailable");
            BTreeMap::new()
        }
    }
}

/// Whether this server is a replicated cluster member: it advertises itself
/// and its role is clustered. The Activity page's `clustered` fact and every
/// control that needs another node (intake) read this one answer.
pub(crate) fn replicated_cluster(state: &AppState) -> bool {
    state.cluster_advertisement && state.cluster.role().is_clustered()
}

async fn peer_activity(state: &AppState) -> PeerActivityRead {
    // `advertise_host` is the explicit first step toward peer membership.
    // Keeping this guard outside `snapshots()` means the overwhelmingly common
    // SQLite and never-joined paths do not even read the peer directory.
    if !replicated_cluster(state) {
        return PeerActivityRead::LocalOnly;
    }
    match state.peer_activity.snapshots().await {
        Ok(peers) if peers.is_empty() => PeerActivityRead::LocalOnly,
        Ok(peers) => PeerActivityRead::Peers(peers),
        Err(_) => PeerActivityRead::DirectoryUnavailable,
    }
}

fn peer_status(outcome: &PeerActivityOutcome) -> &'static str {
    match outcome {
        PeerActivityOutcome::Answered(_) => "answered",
        PeerActivityOutcome::Unhealthy => "unhealthy",
        PeerActivityOutcome::Unsupported => "unsupported",
        PeerActivityOutcome::Unreachable => "unreachable",
        PeerActivityOutcome::LocalUnavailable => "local_unavailable",
        PeerActivityOutcome::TimedOut => "timed_out",
        PeerActivityOutcome::Refused => "refused",
        PeerActivityOutcome::HttpError => "http_error",
        PeerActivityOutcome::InvalidResponse => "invalid_response",
    }
}

fn activity_nodes(local_node_id: &str, peers: &PeerActivityRead) -> Vec<ActivityNodeStatus> {
    let mut nodes = vec![ActivityNodeStatus {
        node_id: Some(local_node_id.to_owned()),
        status: "answered",
    }];
    match peers {
        PeerActivityRead::Peers(outcomes) => nodes.extend(outcomes.iter().map(
            |(node_id, outcome)| ActivityNodeStatus {
                node_id: Some(node_id.clone()),
                status: peer_status(outcome),
            },
        )),
        PeerActivityRead::DirectoryUnavailable => nodes.push(ActivityNodeStatus {
            node_id: None,
            status: "unavailable",
        }),
        PeerActivityRead::LocalOnly => {}
    }
    nodes
}

fn clustered_workers(
    local_node_id: &str,
    local: super::internal_activity::ActivityWorkers,
    peers: &PeerActivityRead,
) -> BTreeMap<String, super::internal_activity::ActivityWorkers> {
    let mut workers = BTreeMap::from([(local_node_id.to_owned(), local)]);
    if let PeerActivityRead::Peers(outcomes) = peers {
        for (node_id, outcome) in outcomes.iter() {
            if let PeerActivityOutcome::Answered(snapshot) = outcome {
                if let Some(observation) = &snapshot.workers {
                    workers.insert(node_id.clone(), observation.as_ref().clone());
                }
            }
        }
    }
    workers
}

fn clustered_deliveries(
    local_node_id: &str,
    local: Vec<Delivery>,
    peers: &PeerActivityRead,
) -> Vec<ClusterDelivery> {
    let mut out = local
        .into_iter()
        .map(|delivery| ClusterDelivery::local(delivery, local_node_id))
        .collect::<Vec<_>>();
    if let PeerActivityRead::Peers(outcomes) = peers {
        for (node_id, outcome) in outcomes.iter() {
            let PeerActivityOutcome::Answered(snapshot) = outcome else {
                continue;
            };
            out.extend(
                snapshot
                    .deliveries
                    .iter()
                    .cloned()
                    .map(|delivery| ClusterDelivery::peer(delivery, node_id.clone())),
            );
        }
    }
    // The worker reports a remote-placed stream; the node that placed it
    // holds the attempts. Join them here, where both are in hand.
    let mut placements = super::internal_activity::recent_stream_placements();
    if let PeerActivityRead::Peers(outcomes) = peers {
        for (_, outcome) in outcomes.iter() {
            if let PeerActivityOutcome::Answered(snapshot) = outcome {
                placements.extend(snapshot.placements.iter().cloned());
            }
        }
    }
    for delivery in &mut out {
        super::internal_activity::join_stream_placements(
            &mut delivery.route,
            delivery.session_id.as_deref(),
            &delivery.node_id,
            &placements,
        );
        super::internal_activity::join_stream_client(
            &mut delivery.viewer,
            &delivery.route,
            delivery.session_id.as_deref(),
            &delivery.node_id,
            &placements,
        );
    }
    out.sort_by(|left, right| {
        right
            .started_unix
            .cmp(&left.started_unix)
            .then(left.method.cmp(&right.method))
            .then(left.file_id.cmp(&right.file_id))
            .then(left.user.cmp(&right.user))
            .then(left.node_id.cmp(&right.node_id))
    });
    out
}

fn clustered_source_processed(
    mut local: Vec<SourceProcessedRow>,
    peers: &PeerActivityRead,
) -> Vec<SourceProcessedRow> {
    if let PeerActivityRead::Peers(outcomes) = peers {
        for (_, outcome) in outcomes.iter() {
            if let PeerActivityOutcome::Answered(snapshot) = outcome {
                local.extend(snapshot.source_processed.iter().cloned());
            }
        }
    }
    local.sort_by(|left, right| {
        right
            .started_unix
            .cmp(&left.started_unix)
            .then(left.stop_id.cmp(&right.stop_id))
    });
    local.truncate(128);
    local
}

fn clustered_receiver_processed(
    mut local: Vec<ReceiverProcessedRow>,
    peers: &PeerActivityRead,
) -> Vec<ReceiverProcessedRow> {
    if let PeerActivityRead::Peers(outcomes) = peers {
        for (_, outcome) in outcomes.iter() {
            if let PeerActivityOutcome::Answered(snapshot) = outcome {
                local.extend(snapshot.receiver_processed.iter().cloned());
            }
        }
    }
    local.sort_by(|left, right| left.stop_id.cmp(&right.stop_id));
    local.truncate(128);
    local
}

fn receiver_processed_owner<'a>(
    peers: &'a PeerActivityRead,
    stop_id: &str,
) -> Result<Option<&'a str>, ()> {
    let PeerActivityRead::Peers(outcomes) = peers else {
        return match peers {
            PeerActivityRead::LocalOnly => Ok(None),
            PeerActivityRead::DirectoryUnavailable => Err(()),
            PeerActivityRead::Peers(_) => unreachable!(),
        };
    };
    let mut owner = None;
    let mut incomplete = false;
    for (node_id, outcome) in outcomes.iter() {
        match outcome {
            PeerActivityOutcome::Answered(snapshot) => {
                if snapshot
                    .receiver_processed
                    .iter()
                    .any(|row| row.stop_id == stop_id)
                    && owner.replace(node_id.as_str()).is_some()
                {
                    return Err(());
                }
            }
            _ => incomplete = true,
        }
    }
    if owner.is_none() && incomplete {
        Err(())
    } else {
        Ok(owner)
    }
}

/// Resolve one signed Stop target only from an answered, node-checked Activity
/// snapshot. Silence and duplicate ownership cannot become a guessed address.
fn source_processed_owner<'a>(
    peers: &'a PeerActivityRead,
    stop_id: &str,
) -> Result<Option<&'a str>, ()> {
    let PeerActivityRead::Peers(outcomes) = peers else {
        return match peers {
            PeerActivityRead::LocalOnly => Ok(None),
            PeerActivityRead::DirectoryUnavailable => Err(()),
            PeerActivityRead::Peers(_) => unreachable!(),
        };
    };
    let mut owner = None;
    let mut incomplete = false;
    for (node_id, outcome) in outcomes.iter() {
        match outcome {
            PeerActivityOutcome::Answered(snapshot) => {
                if snapshot
                    .source_processed
                    .iter()
                    .map(|row| &row.stop_id)
                    .chain(
                        snapshot
                            .deliveries
                            .iter()
                            .filter_map(|row| row.shared.as_ref().map(|shared| &shared.stop_id)),
                    )
                    .any(|id| id == stop_id)
                    && owner.replace(node_id.as_str()).is_some()
                {
                    return Err(());
                }
            }
            _ => incomplete = true,
        }
    }
    if owner.is_none() && incomplete {
        Err(())
    } else {
        Ok(owner)
    }
}

fn clustered_live_tv(
    mut local: Vec<crate::live_tv::LiveTvActivity>,
    peers: &PeerActivityRead,
) -> Vec<crate::live_tv::LiveTvActivity> {
    // The owner reports a relayed viewer; the node that relayed the start
    // holds the device. Join them here, where both are in hand.
    let mut notes = super::internal_activity::recent_live_clients();
    if let PeerActivityRead::Peers(outcomes) = peers {
        for (_, outcome) in outcomes.iter() {
            if let PeerActivityOutcome::Answered(snapshot) = outcome {
                local.extend(snapshot.live_tv.iter().cloned());
                notes.extend(snapshot.live_clients.iter().cloned());
            }
        }
    }
    super::internal_activity::join_live_clients(&mut local, &notes);
    local.sort_by(|left, right| {
        left.owner_node_id
            .cmp(&right.owner_node_id)
            .then(left.channel_number.cmp(&right.channel_number))
            .then(left.user.cmp(&right.user))
            .then(left.age_seconds.cmp(&right.age_seconds))
    });
    local
}

fn clustered_analysis_progress(
    local_node_id: &str,
    local: Vec<crate::state::AnalysisProgress>,
    peers: &PeerActivityRead,
) -> Vec<serde_json::Value> {
    let mut rows = local
        .into_iter()
        .map(|progress| (local_node_id.to_owned(), progress))
        .collect::<Vec<_>>();
    if let PeerActivityRead::Peers(outcomes) = peers {
        for (node_id, outcome) in outcomes.iter() {
            let PeerActivityOutcome::Answered(snapshot) = outcome else {
                continue;
            };
            rows.extend(
                snapshot
                    .analysis
                    .iter()
                    .cloned()
                    .map(|progress| (node_id.clone(), progress)),
            );
        }
    }
    rows.sort_by(|left, right| {
        right
            .1
            .updated_at_ms
            .cmp(&left.1.updated_at_ms)
            .then(left.0.cmp(&right.0))
            .then(left.1.job_id.cmp(&right.1.job_id))
    });
    rows.into_iter()
        .take(64)
        .filter_map(|(node_id, progress)| {
            let mut value = serde_json::to_value(progress).ok()?;
            value["node_id"] = serde_json::Value::String(node_id);
            Some(value)
        })
        .collect()
}

fn missing_activity_summary(peers: &PeerActivityRead) -> Option<String> {
    match peers {
        PeerActivityRead::LocalOnly => None,
        PeerActivityRead::DirectoryUnavailable => {
            Some("cluster peer directory did not answer".to_owned())
        }
        PeerActivityRead::Peers(outcomes) => {
            let missing = outcomes
                .iter()
                .filter(|(_, outcome)| !matches!(outcome, PeerActivityOutcome::Answered(_)))
                .collect::<Vec<_>>();
            if missing.is_empty() {
                return None;
            }
            let shown = missing
                .iter()
                .take(3)
                .map(|(node_id, outcome)| format!("{node_id} ({})", peer_status(outcome)))
                .collect::<Vec<_>>()
                .join(", ");
            let remainder = missing.len().saturating_sub(3);
            Some(if remainder == 0 {
                format!("{shown} did not answer")
            } else {
                format!("{shown}, and {remainder} more did not answer")
            })
        }
    }
}

#[derive(Clone, Serialize)]
struct OfflineWork {
    id: String,
    /// `prepare` or `send`; neither is a playback session.
    kind: &'static str,
    user: String,
    file_id: i64,
    item_id: Option<i64>,
    title: String,
    state: String,
    phase: String,
    target_height: i64,
    percent: Option<u8>,
    bytes_sent: Option<u64>,
    bytes_total: i64,
    started_unix: i64,
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Library scan state, one row per library, in the shape `scans` has always
/// had on the detail response.
async fn scan_rows(state: &AppState) -> Result<Vec<serde_json::Value>, ApiError> {
    let statuses = state.jobs.all_statuses().await;
    let names: HashMap<i64, String> = if statuses.is_empty() {
        HashMap::new()
    } else {
        state
            .store
            .list_libraries()
            .await?
            .into_iter()
            .map(|l| (l.id, l.name))
            .collect()
    };
    Ok(statuses
        .into_iter()
        .map(|(id, st)| {
            serde_json::json!({
                "library_id": id,
                "library": names.get(&id).cloned().unwrap_or_else(|| format!("#{id}")),
                "status": st,
            })
        })
        .collect())
}

/// The pre-transcode pass's current title with the node running it, so a
/// clustered page can put its Stop and Skip beside the right machine.
async fn producing_row(state: &AppState) -> Option<serde_json::Value> {
    let now = state.jobs.producing_now().await?;
    let mut row = serde_json::to_value(now).ok()?;
    row["node_id"] = serde_json::json!(state.node_id);
    Some(row)
}

fn json_rows<T: Serialize>(
    rows: impl IntoIterator<Item = T>,
) -> Result<Vec<serde_json::Value>, ApiError> {
    rows.into_iter()
        .map(|row| serde_json::to_value(row).map_err(|error| ApiError::Internal(error.to_string())))
        .collect()
}

/// This node's work besides streams, for a peer's Activity snapshot. Every
/// list is the node's own; the asking ingress strips the operator-only ones
/// for a household reader. A list that cannot be read is sent empty rather
/// than failing the whole snapshot.
pub(super) async fn local_node_work(state: &AppState) -> super::internal_activity::NodeWork {
    let offline = offline_work(state).await.unwrap_or_default();
    super::internal_activity::NodeWork {
        processes: json_rows(plurx_core::process::priority::running()).unwrap_or_default(),
        retained_output: json_rows(state.transcode.retained_output_snapshot()).unwrap_or_default(),
        producing: producing_row(state).await,
        offline: json_rows(&offline).unwrap_or_default(),
        scans: scan_rows(state).await.unwrap_or_default(),
        disk_work: Some(disk_work()),
        output_room_bytes: output_room(state).await,
    }
}

/// Bytes this node can still give one output preparation, or `None` when it
/// cannot say.
async fn output_room(state: &AppState) -> Option<i64> {
    let stored = state
        .applied
        .setting(plurx_core::store::keys::CACHE_MAX_GB)
        .await
        .ok()?;
    state
        .transcode
        .observed_output_room(crate::cachekeep::cache_budget(stored.as_deref()))
}

/// [`output_room`] of each of `nodes` that says. Peers are read once, through
/// Activity's shared snapshot, and only when one of them is asked about.
pub(super) async fn output_rooms(
    state: &AppState,
    nodes: &std::collections::BTreeSet<String>,
) -> HashMap<String, i64> {
    let mut rooms = HashMap::new();
    if nodes.contains(&state.node_id) {
        if let Some(room) = output_room(state).await {
            rooms.insert(state.node_id.clone(), room);
        }
    }
    if nodes.iter().any(|node| *node != state.node_id) {
        rooms.extend(peer_output_rooms(&peer_activity(state).await, nodes));
    }
    rooms
}

/// The room each peer of `nodes` reported. One that did not answer, or that
/// predates the field, is left out.
fn peer_output_rooms(
    peers: &PeerActivityRead,
    nodes: &std::collections::BTreeSet<String>,
) -> HashMap<String, i64> {
    let PeerActivityRead::Peers(outcomes) = peers else {
        return HashMap::new();
    };
    outcomes
        .iter()
        .filter(|(node_id, _)| nodes.contains(node_id))
        .filter_map(|(node_id, outcome)| {
            let PeerActivityOutcome::Answered(snapshot) = outcome else {
                return None;
            };
            let room = snapshot.node_work.as_ref()?.output_room_bytes?;
            Some((node_id.clone(), room))
        })
        .collect()
}

/// GET /api/v1/system/io — how Cinema is using the library disks, in the
/// shape Curator publishes too: `devices` (each NFS export a node
/// reads, its mount paths and how it is answering) and `claims` (the
/// background reads holding one).
///
/// An admin may read it, and so may Curator with the key Cinema already
/// shares with it (`monarr_api_key`, sent as `Authorization: Bearer`).
///
/// Advisory and short-lived: a reader treats it as unknown after `ttl_s`, and
/// nothing in Cinema waits on a peer's answer. Playback is not a claim here;
/// it is never admitted against this view.
pub async fn system_io(
    State(state): State<AppState>,
    headers: HeaderMap,
    admin: Result<AdminUser, ApiError>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !curator_key_presented(&state, &headers).await? {
        admin?;
    }
    let mut nodes = vec![(state.node_id.clone(), disk_work())];
    if let PeerActivityRead::Peers(outcomes) = &peer_activity(&state).await {
        for (node_id, outcome) in outcomes.iter() {
            if let PeerActivityOutcome::Answered(snapshot) = outcome {
                if let Some(work) = snapshot
                    .node_work
                    .as_ref()
                    .and_then(|work| work.disk_work.clone())
                {
                    nodes.push((node_id.clone(), work));
                }
            }
        }
    }
    Ok(Json(system_io_document(&nodes, crate::state::clock_ms())))
}

/// Whether the request carries Curator's key as a bearer token. An empty
/// key matches nothing.
///
/// It reads the key from the store, not the node's applied settings view: a
/// read that decides authentication stays a quorum read, so a node that has
/// not yet applied a rotated key never admits the old one
/// (`applied_settings_inventory`).
async fn curator_key_presented(state: &AppState, headers: &HeaderMap) -> Result<bool, ApiError> {
    let Some(presented) = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(false);
    };
    let key = state
        .store
        .get_setting(keys::MONARR_API_KEY)
        .await?
        .unwrap_or_default();
    let key = key.trim();
    Ok(!key.is_empty() && constant_time_eq(presented.as_bytes(), key.as_bytes()))
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0_u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

/// Unix milliseconds as an RFC 3339 UTC time, as the shared `/system/io`
/// shape carries every time.
fn rfc3339(ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

/// Claims and readings stay fresh this long; a reader treats them as unknown after.
const SYSTEM_IO_TTL_S: u64 = 60;

/// The `/system/io` document from each node's [`disk_work`]. One device per
/// NFS export, merged across the nodes that mount it: every mount path is a
/// store, and the device answers with its worst state.
pub(crate) fn system_io_document(
    nodes: &[(String, serde_json::Value)],
    now_ms: i64,
) -> serde_json::Value {
    fn rank(state: &str) -> u8 {
        match state {
            "saturated" => 2,
            "strained" => 1,
            _ => 0,
        }
    }
    let mut claims = Vec::new();
    let mut devices: Vec<serde_json::Value> = Vec::new();
    for (node, work) in nodes {
        if let Some(scan) = work.get("scan").filter(|scan| scan.is_object()) {
            claims.push(serde_json::json!({
                "app": "cinema",
                "device_id": scan.get("disk"),
                "class": "scan",
                "kind": "hdr10plus_generation",
                "bytes_est": serde_json::Value::Null,
                "started": scan
                    .get("started_ms")
                    .and_then(serde_json::Value::as_i64)
                    .and_then(rfc3339),
                "ttl": SYSTEM_IO_TTL_S,
                "node": node,
                "title": scan.get("title"),
            }));
        }
        for reading in work
            .get("disks")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(source) = reading.get("source").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let state = reading
                .get("pressure")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("ok");
            let store = serde_json::json!({
                "path": reading.get("mount_point"),
                "state": state,
                "latency_ms": reading.get("read_ms"),
                "read_bps": reading.get("read_bytes_per_s"),
                "write_bps": reading.get("write_bytes_per_s"),
                "node": node,
                "read_bytes_per_s": reading.get("read_bytes_per_s"),
                "write_bytes_per_s": reading.get("write_bytes_per_s"),
                "read_ms": reading.get("read_ms"),
                "write_ms": reading.get("write_ms"),
            });
            match devices
                .iter_mut()
                .find(|device| device["device_id"].as_str() == Some(source))
            {
                Some(device) => {
                    if rank(state) > rank(device["state"].as_str().unwrap_or("ok")) {
                        device["state"] = serde_json::Value::from(state);
                    }
                    if let Some(stores) = device["stores"].as_array_mut() {
                        stores.push(store);
                    }
                }
                None => devices.push(serde_json::json!({
                    "device_id": source,
                    "label": source.rsplit(['/', ':']).find(|part| !part.is_empty()).unwrap_or(source),
                    "kind": "nfs",
                    "state": state,
                    "stores": [store],
                })),
            }
        }
    }
    serde_json::json!({
        "app": "cinema",
        "generated_at": rfc3339(now_ms),
        "ttl_s": SYSTEM_IO_TTL_S,
        "devices": devices,
        "claims": claims,
    })
}

/// This node's background disk reads, for the Activity page's Work and
/// Disks views: the HDR10+ generation scan it runs, the disks it is leaving
/// alone after a starved read, and how each NFS export is answering.
pub(crate) fn disk_work() -> serde_json::Value {
    serde_json::json!({
        "scan": crate::hdr10plus_generation::scan_status(),
        "waits": crate::hdr10plus_generation::disk_waits(),
        "disks": crate::disk_io::readings(),
    })
}

async fn offline_work(state: &AppState) -> Result<Vec<OfflineWork>, ApiError> {
    let now = now_unix();
    let rows = state
        .store
        // Lease touches are deliberately throttled to one SQLite write per
        // minute. Fetch a 65-second candidate window, then use the exact
        // process-local response meter below to decide whether it is sending
        // now; this preserves the write bound without a false 40-second gap.
        .offline_activity_packages(&state.node_id, now, now.saturating_sub(65), 50)
        .await?;
    let rows: Vec<_> = rows
        .into_iter()
        .filter_map(|row| {
            let transfer_bytes = row
                .lease_active
                .then(|| state.offline.transfer_bytes(&row.package.id))
                .flatten();
            (row.package.state != "ready" || transfer_bytes.is_some())
                .then_some((row, transfer_bytes))
        })
        .collect();
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut work = Vec::with_capacity(rows.len());
    for (row, transfer_bytes) in rows {
        let item_id = row.item_id;
        let title = row.title;
        let user = row.user_name;
        let package = row.package;
        work.push(OfflineWork {
            id: package.id.clone(),
            kind: if transfer_bytes.is_some() {
                "send"
            } else {
                "prepare"
            },
            user,
            file_id: package.file_id,
            item_id,
            title,
            state: package.state,
            phase: package.phase,
            target_height: package.target_height,
            percent: (package.progress_millis > 0)
                .then_some(((package.progress_millis.clamp(0, 1_000) * 100) / 1_000) as u8),
            bytes_sent: transfer_bytes,
            bytes_total: package.actual_bytes.unwrap_or(package.estimated_bytes),
            started_unix: package.created_at,
        });
    }
    Ok(work)
}

fn activity_bytes(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;
    if bytes >= GIB {
        format!("{:.1} GB", bytes as f64 / GIB as f64)
    } else {
        format!("{} MB", bytes.div_ceil(MIB))
    }
}

/// GET /api/v1/activity — everything in flight, for the always-visible
/// indicator in the app header. Empty array = the server is idle.
pub async fn activity(
    _user: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<Activity>>, ApiError> {
    if !replicated_cluster(&state) {
        let mut activities = local_activity(&state).await?;
        activities.extend(background_jobs_activity(&state).await);
        return Ok(Json(activities));
    }

    // Local Store work and the bounded peer round overlap. A healthy peer can
    // never add another sequential wave to the page, and the common two-second
    // peer deadline remains the only added clustered wait.
    let (activities, peers, background) = tokio::join!(
        local_activity(&state),
        peer_activity(&state),
        background_jobs_activity(&state)
    );
    let mut activities = activities?;
    if matches!(peers, PeerActivityRead::LocalOnly) {
        activities.extend(background);
        return Ok(Json(activities));
    }

    let remote = match &peers {
        PeerActivityRead::Peers(outcomes) => outcomes
            .iter()
            .filter_map(|(_, outcome)| match outcome {
                PeerActivityOutcome::Answered(snapshot) => Some(snapshot.deliveries.len()),
                _ => None,
            })
            .sum::<usize>(),
        PeerActivityRead::LocalOnly | PeerActivityRead::DirectoryUnavailable => 0,
    };
    let streams = local_streams(&state).await.saturating_add(remote);
    let live_tv = clustered_live_tv(state.live_tv.activities(), &peers);
    activities.retain(|activity| activity.kind != "live_tv");
    if !live_tv.is_empty() {
        activities.push(Activity {
            kind: "live_tv",
            label: format!(
                "{} active Live TV session{}",
                live_tv.len(),
                if live_tv.len() == 1 { "" } else { "s" }
            ),
            detail: None,
            percent: None,
            count: Some(live_tv.len()),
        });
    }

    // The local row counts this node only. Replace it with the cluster total
    // while retaining the established scan -> stream -> background-work order.
    activities.retain(|activity| activity.kind != "stream");
    if streams > 0 {
        let channel_context = crate::http::library_channels::active_contexts(
            &state.transcode.active_session_ids().await,
        );
        let stream_detail = (!channel_context.is_empty()).then(|| {
            channel_context
                .into_iter()
                .map(|(channel, programme)| format!("{channel} — {programme}"))
                .collect::<Vec<_>>()
                .join(" · ")
        });
        let insert_at = activities
            .iter()
            .take_while(|activity| matches!(activity.kind, "scan" | "enrich"))
            .count();
        activities.insert(
            insert_at,
            Activity {
                kind: "stream",
                label: if streams == 1 {
                    "1 active stream".to_owned()
                } else {
                    format!("{streams} active streams")
                },
                detail: stream_detail,
                percent: None,
                count: Some(streams),
            },
        );
    }
    if let Some(detail) = missing_activity_summary(&peers) {
        activities.insert(
            0,
            Activity {
                kind: "cluster_degraded",
                label: "Activity incomplete".to_owned(),
                detail: Some(detail),
                percent: None,
                count: None,
            },
        );
    }
    activities.extend(background);
    Ok(Json(activities))
}

/// The header pill's count of durable background jobs running anywhere in
/// the cluster: one grouped count over the shared queue, the same read the
/// Background jobs page makes. `None` when nothing runs. A queue that cannot
/// be read must not fail the indicator, but it is not an idle one either, so
/// it says the picture is incomplete.
async fn background_jobs_activity(state: &AppState) -> Option<Activity> {
    let counts = match state.store.job_counts(crate::state::clock_ms()).await {
        Ok(counts) => counts,
        Err(error) => {
            tracing::debug!(%error, "background job counts unavailable for the activity pill");
            return Some(Activity {
                kind: "cluster_degraded",
                label: "Activity incomplete".to_owned(),
                detail: Some("Background jobs could not be counted".to_owned()),
                percent: None,
                count: None,
            });
        }
    };
    running_jobs_activity(&counts)
}

fn running_jobs_activity(
    counts: &[plurx_core::store::background_jobs::JobCount],
) -> Option<Activity> {
    let running = counts
        .iter()
        .filter(|count| count.state == "running")
        .map(|count| count.count.max(0))
        .sum::<i64>();
    (running > 0).then(|| Activity {
        kind: "background_jobs",
        label: if running == 1 {
            "1 background job running".to_owned()
        } else {
            format!("{running} background jobs running")
        },
        detail: None,
        percent: None,
        count: usize::try_from(running).ok(),
    })
}

/// One capture, as the header pill says it to anyone signed in: the channel
/// and how much longer. The label already carries the title.
///
/// Nothing here names the machine or the file. `GET /activity` answers every
/// household member, and the recording routes already keep a capture's path
/// and its tuner's node out of what they publish (`PublicDvrRecording`); the
/// owner is in the recording's diagnostics for those allowed to read them.
/// The web client builds the same sentence from a recording row
/// (`dvrRecordingDetail` in `live-tv.js`) while Activity is open, so the two
/// must stay word for word alike.
fn dvr_activity_detail(recording: &crate::live_tv::dvr::DvrActivity) -> String {
    let channel = format!("{} {}", recording.channel_number, recording.channel_name);
    // Rounded like the client's sentence, so the pill does not change its
    // number when the reader opens Activity.
    let minutes = (recording.seconds_left.max(0) + 30) / 60;
    format!("{} · {minutes} min left", channel.trim())
}

/// Every stream this node is delivering: HLS sessions, remuxes and direct
/// plays, the same rows Activity lists as deliveries.
async fn local_streams(state: &AppState) -> usize {
    state.transcode.active_sessions().await
        + state.streams.list().len()
        + state.direct_plays.list().len()
        // A shared VOD is already one of the active sessions.
        + state
            .transcode
            .source_shared_activities()
            .iter()
            .filter(|row| row.kind != crate::transcode::source_actor::SourceSharedKind::Vod)
            .count()
}

async fn local_activity(state: &AppState) -> Result<Vec<Activity>, ApiError> {
    let mut activities = Vec::new();

    // Anything holding a tuner and writing to a disk has to be attributable
    // from inside the product. The pill says what it is; Activity and
    // Recordings say why, where and how to stop it, to those allowed to know.
    for recording in state.live_tv.recording_activities() {
        activities.push(Activity {
            kind: "record",
            label: format!("Recording {}", recording.title),
            detail: Some(dvr_activity_detail(&recording)),
            percent: recording.percent,
            count: None,
        });
    }

    let live_tv = state.live_tv.activities();
    if !live_tv.is_empty() {
        activities.push(Activity {
            kind: "live_tv",
            label: if live_tv.len() == 1 {
                "1 active Live TV session".to_owned()
            } else {
                format!("{} active Live TV sessions", live_tv.len())
            },
            detail: None,
            percent: None,
            count: Some(live_tv.len()),
        });
    }

    let mut statuses: Vec<_> = state
        .jobs
        .all_statuses()
        .await
        .into_iter()
        .filter(|(_, s)| s.running)
        .collect();
    statuses.sort_by_key(|(id, _)| *id);
    let names: HashMap<i64, String> = if statuses.is_empty() {
        HashMap::new()
    } else {
        state
            .store
            .list_libraries()
            .await?
            .into_iter()
            .map(|l| (l.id, l.name))
            .collect()
    };
    for (id, status) in statuses {
        let name = names.get(&id).cloned().unwrap_or_else(|| format!("#{id}"));
        let enriching = status.phase.as_deref() == Some("enriching");
        let queued = status.phase.as_deref() == Some("queued");
        let (kind, label) = if queued {
            (
                "scan",
                format!("Queued scan for {name} · waiting for a worker"),
            )
        } else if enriching {
            ("enrich", format!("Fetching metadata for {name}"))
        } else {
            ("scan", format!("Scanning {name}"))
        };
        let (detail, percent) = match status.progress.filter(|_| !enriching && !queued) {
            Some(p) if p.found > 0 => (
                Some(format!("{} of {} files", p.processed, p.found)),
                Some(((p.processed * 100 / p.found).min(100)) as u8),
            ),
            _ => (None, None),
        };
        activities.push(Activity {
            kind,
            label,
            detail,
            percent,
            count: None,
        });
    }

    let streams = local_streams(state).await;
    if streams > 0 {
        let channel_context = crate::http::library_channels::active_contexts(
            &state.transcode.active_session_ids().await,
        );
        let detail = if channel_context.is_empty() {
            None
        } else {
            Some(
                channel_context
                    .into_iter()
                    .map(|(channel, programme)| format!("{channel} — {programme}"))
                    .collect::<Vec<_>>()
                    .join(" · "),
            )
        };
        activities.push(Activity {
            kind: "stream",
            label: if streams == 1 {
                "1 active stream".to_owned()
            } else {
                format!("{streams} active streams")
            },
            detail,
            percent: None,
            count: Some(streams),
        });
    }

    // The pre-transcode pass. It is the only background job that holds an
    // encoder for hours, and it was the only one that never said so: an admin
    // who found a busy ffmpeg had no way, from inside plurx, to learn what it
    // was or why it had chosen that file.
    if let Some(p) = state.jobs.producing_now().await {
        activities.push(Activity {
            kind: "produce",
            label: format!("Pre-transcoding {}", p.title),
            detail: Some(format!("{} · {} of {}", p.reason, p.index, p.total)),
            // Titles done, not percent of this encode — the encoder does not
            // report a percentage and inventing one would be a lie that reads
            // like a measurement.
            percent: None,
            count: None,
        });
    }

    for work in offline_work(state).await? {
        let sending = work.kind == "send";
        activities.push(Activity {
            kind: if sending {
                "offline_send"
            } else {
                "offline_prepare"
            },
            label: if sending {
                format!("Sending offline · {}", work.title)
            } else {
                format!("Preparing offline · {}", work.title)
            },
            detail: if sending {
                Some(format!(
                    "{} / {}",
                    activity_bytes(work.bytes_sent.unwrap_or(0)),
                    activity_bytes(work.bytes_total.max(0) as u64)
                ))
            } else if work.state == "queued" {
                Some(format!("Waiting for encoder · {}p", work.target_height))
            } else {
                Some(format!(
                    "{} · {}p",
                    work.phase.replace('_', " "),
                    work.target_height
                ))
            },
            percent: (!sending).then_some(work.percent).flatten(),
            count: None,
        });
    }

    if let Some((label, detail)) = state.trakt.activity().await {
        activities.push(Activity {
            kind: "trakt",
            label,
            detail,
            percent: None,
            count: None,
        });
    }

    Ok(activities)
}

/// One live delivery, whatever route it takes to the screen.
///
/// A new array rather than fields grafted onto `sessions`: that array means
/// "HLS sessions" to every native client parsing it today, and two of the four
/// rows here are not sessions at all.
#[derive(Serialize)]
pub struct Delivery {
    pub vod_observation: Option<crate::vodserve::VodActivityObservation>,
    /// `direct` · `remux` · `hls-copy` · `transcode`.
    pub method: &'static str,
    /// Present for HLS: `vod` or `live-recovery`.
    pub presentation: Option<&'static str>,
    /// Who is watching. Exactly what `sessions[].user_name` has always
    /// carried on this endpoint — see the handler's note on who may look. This
    /// array names no one a `sessions` row would not have named.
    pub user: String,
    pub file_id: i64,
    pub item_id: i64,
    pub title: String,
    pub started_unix: i64,
    /// Seconds since this delivery last showed a sign of life: `last_access`
    /// for a session, the last byte handed over for a remux, and for a direct
    /// play the last range request or progress beacon — which is the clock the
    /// idle expiry runs on.
    pub idle_seconds: u64,
    /// One-way correlation for the `sessions` row this stream belongs to.
    /// The raw HLS capability is never exposed through diagnostics.
    pub session_id: Option<String>,
    /// What `POST /activity/streams/stop` takes for this row: `kind` is
    /// `session` (an HLS/VOD session, `stop_id` = `session_id`) or `direct`
    /// (a direct play or progressive remux, `stop_id` its one-way handle), or
    /// `shared` (a stream served over a share, `stop_id` = `shared.stop_id`).
    pub stop_kind: Option<&'static str>,
    pub stop_id: Option<String>,
    /// Bytes handed to this client, where anything counts them. Direct play
    /// counts nothing: `serve_file_range` hands a file to axum and never sees
    /// the bytes leave, and metering it would mean wrapping every 206 body.
    pub delivered_bytes: Option<i64>,
    pub delivered_bps: Option<i64>,
    /// `client` (device label), `position_ms` and `position_age_ms` for a
    /// direct play or remux; absent where the server does not know them.
    #[serde(flatten)]
    pub viewer: super::internal_activity::DeliveryViewer,
    /// Viewer's node, worker and how the work got there
    /// (CLUSTER-FEATURE-VISIBILITY.md, "Activity roles").
    #[serde(flatten)]
    pub route: super::internal_activity::ActivityRoute,
    /// Present when this stream is served over a share, for an administrator.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared: Option<SharedPlayback>,
}

/// The parts of a delivery row that a share decides who may see.
struct SharedParts<'a> {
    shared: &'a mut Option<SharedPlayback>,
    user: &'a str,
    title: &'a str,
    file_id: &'a mut i64,
    item_id: &'a mut i64,
    stop_kind: &'a mut Option<&'static str>,
    stop_id: &'a mut Option<String>,
}

trait SharedRow {
    fn shared_parts(&mut self) -> SharedParts<'_>;
}

impl SharedRow for Delivery {
    fn shared_parts(&mut self) -> SharedParts<'_> {
        SharedParts {
            shared: &mut self.shared,
            user: &self.user,
            title: &self.title,
            file_id: &mut self.file_id,
            item_id: &mut self.item_id,
            stop_kind: &mut self.stop_kind,
            stop_id: &mut self.stop_id,
        }
    }
}

impl SharedRow for ClusterDelivery {
    fn shared_parts(&mut self) -> SharedParts<'_> {
        SharedParts {
            shared: &mut self.shared,
            user: &self.user,
            title: &self.title,
            file_id: &mut self.file_id,
            item_id: &mut self.item_id,
            stop_kind: &mut self.stop_kind,
            stop_id: &mut self.stop_id,
        }
    }
}

/// Fit the shared rows to their reader. An administrator gets viewer codes
/// short enough to say aloud; a household reader keeps the row but not which
/// title, which server, which person, or how to stop it.
fn finish_shared_rows<T: SharedRow>(mut rows: Vec<T>, admin: bool) -> Vec<T> {
    if admin {
        super::activity_shared::show_viewer_codes(
            rows.iter_mut()
                .filter_map(|row| row.shared_parts().shared.as_mut()),
        );
        return rows;
    }
    for row in &mut rows {
        let row = row.shared_parts();
        if super::activity_shared::is_shared_row(row.shared.as_ref(), row.user, row.title) {
            *row.shared = None;
            *row.file_id = 0;
            *row.item_id = 0;
            *row.stop_kind = None;
            *row.stop_id = None;
        }
    }
    rows
}

/// The same for the native `sessions` rows, whose ids keep their type.
fn hide_shared_sessions(sessions: &mut [crate::transcode::SessionInfo]) {
    for session in sessions {
        if super::activity_shared::is_shared_row(None, &session.user_name, &session.item_title) {
            session.file_id = 0;
            session.item_id = 0;
        }
    }
}

/// Everything currently being delivered, from the places that know.
///
/// Deliberately a join at read time rather than one registry. The two session
/// registries own exact lifetimes — a reap, a `StreamGuard` drop — and their
/// locks disagree by necessity: `TranscodeManager` uses an async mutex because
/// its holders await, `progressive::Streams` a sync one because a `Drop`
/// deregisters and a `Drop` cannot await. Merging them would have forced one
/// answer onto the other. Here, in an async handler, both can simply be read.
async fn deliveries(
    state: &AppState,
    admin: bool,
) -> (Vec<crate::transcode::SessionInfo>, Vec<Delivery>) {
    let sessions = state.transcode.list_deliveries().await;
    let sharing_sources = state
        .transcode
        .source_session_ingress(&state.source_http_starts.ingress_nodes());
    let mut shared = super::activity_shared::local_shared(state, admin).await;
    let mut out: Vec<Delivery> = sessions
        .iter()
        .map(|(s, method)| Delivery {
            shared: None,
            vod_observation: s.vod_observation.clone(),
            method: method.as_str(),
            presentation: Some(s.presentation),
            user: s.user_name.clone(),
            file_id: s.file_id,
            item_id: s.item_id,
            title: s.item_title.clone(),
            started_unix: s.started_unix,
            idle_seconds: s.idle_seconds,
            session_id: Some(crate::transcode::session_log_id(&s.id)),
            stop_kind: Some("session"),
            stop_id: Some(crate::transcode::session_log_id(&s.id)),
            delivered_bytes: Some(s.delivered_bytes),
            delivered_bps: s.delivered_bps,
            viewer: Default::default(),
            route: if sharing_sources.contains_key(&s.id) {
                super::internal_activity::vod_route(
                    &s.id,
                    &s.placement,
                    &sharing_sources,
                    &state.node_id,
                )
            } else {
                super::internal_activity::ActivityRoute::for_session(&s.placement, &state.node_id)
            },
        })
        .collect();

    for row in &mut out {
        row.shared = row
            .session_id
            .as_ref()
            .and_then(|id| shared.sessions.remove(id));
        if let Some(shared) = &row.shared {
            row.stop_kind = Some("shared");
            row.stop_id = Some(shared.stop_id.clone());
        }
    }
    out.extend(shared.rows.into_iter().map(|(method, row)| Delivery {
        vod_observation: None,
        method: method.as_str(),
        presentation: None,
        user: row.user,
        file_id: row.shared.as_ref().map_or(0, |shared| shared.file_id),
        item_id: row.shared.as_ref().map_or(0, |shared| shared.item_id),
        title: row.title,
        started_unix: row.started_unix,
        idle_seconds: row.idle_seconds,
        session_id: None,
        stop_kind: Some("shared"),
        stop_id: row.shared.as_ref().map(|shared| shared.stop_id.clone()),
        delivered_bytes: None,
        delivered_bps: None,
        viewer: row.viewer,
        route: row.route,
        shared: row.shared,
    }));

    // The two routes that hold no session. A remux carries the item id already
    // loaded at stream start, while titles are resolved here so they do not go
    // stale against a rename.
    let mut titles: HashMap<i64, String> = HashMap::new();
    for stream in state.streams.list() {
        out.push(Delivery {
            vod_observation: None,
            shared: None,
            method: crate::delivery::Method::Remux.as_str(),
            presentation: None,
            user: stream.user_name,
            file_id: stream.file_id,
            item_id: stream.item_id,
            title: title_of(state, stream.item_id, &mut titles).await,
            started_unix: stream.started_unix,
            // A remux is one pipe with no `last_access` of its own; how long
            // since a byte left it is the same question.
            idle_seconds: (stream.delivered_idle_ms.max(0) / 1_000) as u64,
            session_id: None,
            stop_kind: Some("direct"),
            stop_id: Some(stream.stop_id),
            delivered_bytes: Some(stream.delivered_bytes),
            delivered_bps: stream.delivered_bps,
            viewer: super::internal_activity::DeliveryViewer {
                client: stream.client.map(str::to_owned),
                position_ms: stream.position_ms,
                position_age_ms: stream.position_age_ms,
            },
            route: super::internal_activity::ActivityRoute::local(&state.node_id),
        });
    }
    for play in state.direct_plays.list() {
        out.push(Delivery {
            vod_observation: None,
            shared: None,
            method: crate::delivery::Method::Direct.as_str(),
            presentation: None,
            user: play.user_name,
            file_id: play.file_id,
            item_id: play.item_id,
            title: title_of(state, play.item_id, &mut titles).await,
            started_unix: play.started_unix,
            idle_seconds: play.idle_seconds,
            session_id: None,
            stop_kind: Some("direct"),
            stop_id: Some(play.stop_id),
            delivered_bytes: None,
            delivered_bps: None,
            viewer: super::internal_activity::DeliveryViewer {
                client: play.client.map(str::to_owned),
                position_ms: play.position_ms,
                position_age_ms: play.position_age_ms,
            },
            route: super::internal_activity::ActivityRoute::local(&state.node_id),
        });
    }
    // Newest first, with a total order so a two-second poll does not reshuffle
    // rows that started in the same second.
    out.sort_by(|a, b| {
        b.started_unix
            .cmp(&a.started_unix)
            .then(a.method.cmp(b.method))
            .then(a.file_id.cmp(&b.file_id))
            .then(a.user.cmp(&b.user))
    });
    let sessions = sessions
        .into_iter()
        .map(|(mut session, _)| {
            session.id = crate::transcode::session_log_id(&session.id);
            session
        })
        .collect();
    (sessions, out)
}

/// An item's title, read once per request however many rows want it.
async fn title_of(state: &AppState, item_id: i64, seen: &mut HashMap<i64, String>) -> String {
    if let Some(title) = seen.get(&item_id) {
        return title.clone();
    }
    let title = state
        .store
        .get_item(item_id)
        .await
        .ok()
        .flatten()
        .map(|i| i.title)
        // A file whose item was deleted mid-play is still a delivery in
        // progress; the row belongs on the page with an honest gap in it
        // rather than being dropped for want of a name.
        .unwrap_or_default();
    seen.insert(item_id, title.clone());
    title
}

/// GET /api/v1/activity/detail — the activity page: live playback sessions,
/// per-library scan state, and the Trakt sync story, all in one shape. Any
/// authenticated user may look (it's their household server); the stop action
/// below is admin-only.
pub async fn activity_detail(
    user: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    // `sessions` is untouched — native clients parse it — and `deliveries` is
    // the superset beside it: the same HLS sessions plus the two routes that
    // were never listed at all.
    //
    // The roster's machine names ride in the same wave rather than following
    // it. This page polls every few seconds; a name read that waits for the
    // peer fan-out to finish would add its latency to every poll for nothing.
    // Learner worker capacity comes from the Operations peer-status cache,
    // fresh for only a few seconds. Read it when the request arrives: the
    // fan-out and admin reads below can outlast that window, and a slow poll
    // must not drop every learner from the page.
    let cached_workers = if user.0.is_admin {
        state.peer_status_cache.worker_observations().await
    } else {
        BTreeMap::new()
    };
    let replicated = replicated_cluster(&state);
    let ((sessions, deliveries), peers, hostnames, source_processed, receiver_processed) =
        if replicated {
            let (local, peers, hostnames, source_processed, receiver_processed) = tokio::join!(
                deliveries(&state, user.0.is_admin),
                peer_activity(&state),
                node_hostnames(&state, user.0.is_admin),
                async {
                    if user.0.is_admin {
                        super::internal_activity::local_source_processed(&state).await
                    } else {
                        Vec::new()
                    }
                },
                async {
                    if user.0.is_admin {
                        super::internal_activity::local_receiver_processed(&state).await
                    } else {
                        Vec::new()
                    }
                },
            );
            (
                local,
                peers,
                hostnames,
                source_processed,
                receiver_processed,
            )
        } else {
            (
                deliveries(&state, user.0.is_admin).await,
                PeerActivityRead::LocalOnly,
                BTreeMap::new(),
                if user.0.is_admin {
                    super::internal_activity::local_source_processed(&state).await
                } else {
                    Vec::new()
                },
                if user.0.is_admin {
                    super::internal_activity::local_receiver_processed(&state).await
                } else {
                    Vec::new()
                },
            )
        };
    // The roster's leader, for the page's leader badge; a local topology read.
    let leader_node_id = if replicated {
        state.cluster.leader_node_id().await
    } else {
        None
    };
    // Topology is configuration, not the number of peers answering this read.
    let clustered = replicated;
    let mut sessions = sessions;
    if !user.0.is_admin {
        hide_shared_sessions(&mut sessions);
    }
    let live_tv = clustered_live_tv(state.live_tv.activities(), &peers);
    let dvr_peers = match &peers {
        PeerActivityRead::Peers(outcomes) => Some(outcomes),
        PeerActivityRead::LocalOnly | PeerActivityRead::DirectoryUnavailable => None,
    };
    let dvr = super::dvr::collect_overview(&state, user.0.id, user.0.is_admin, dvr_peers).await;
    let deliveries = if clustered {
        serde_json::to_value(finish_shared_rows(
            clustered_deliveries(&state.node_id, deliveries, &peers),
            user.0.is_admin,
        ))
        .map_err(|error| ApiError::Internal(error.to_string()))?
    } else {
        serde_json::to_value(finish_shared_rows(deliveries, user.0.is_admin))
            .map_err(|error| ApiError::Internal(error.to_string()))?
    };
    let offline = offline_work(&state).await?;
    let scans = scan_rows(&state).await?;
    let producing = producing_row(&state).await;
    let trakt = state.trakt.status(0).await; // page shows server-wide state
    let linked = state
        .store
        .list_trakt_auth()
        .await?
        .into_iter()
        .next()
        .map(|a| {
            serde_json::json!({
                "trakt_username": a.trakt_username,
                "last_sync_at": (a.last_sync_at > 0).then_some(a.last_sync_at),
            })
        });
    // Per-node work for the redesigned page: this node's lists beside every
    // peer that answered with its own. The top-level lists above stay this
    // node's only, for the clients that read them today.
    let mut nodes = serde_json::Map::new();
    let local_work = super::internal_activity::NodeWork {
        processes: if user.0.is_admin {
            json_rows(plurx_core::process::priority::running())?
        } else {
            Vec::new()
        },
        retained_output: if user.0.is_admin {
            json_rows(state.transcode.retained_output_snapshot())?
        } else {
            Vec::new()
        },
        producing: producing.clone(),
        offline: json_rows(&offline)?,
        scans: scans.clone(),
        disk_work: user.0.is_admin.then(disk_work),
        output_room_bytes: if user.0.is_admin {
            output_room(&state).await
        } else {
            None
        },
    };
    nodes.insert(
        state.node_id.clone(),
        serde_json::to_value(local_work).map_err(|error| ApiError::Internal(error.to_string()))?,
    );
    if let PeerActivityRead::Peers(outcomes) = &peers {
        for (node_id, outcome) in outcomes.iter() {
            let PeerActivityOutcome::Answered(snapshot) = outcome else {
                continue;
            };
            let Some(work) = snapshot.node_work.clone() else {
                continue;
            };
            let work = if user.0.is_admin {
                work
            } else {
                work.for_household()
            };
            nodes.insert(
                node_id.clone(),
                serde_json::to_value(work)
                    .map_err(|error| ApiError::Internal(error.to_string()))?,
            );
        }
    }
    let mut response = serde_json::json!({
        "clustered": clustered,
        "local_node_id": state.node_id,
        "leader_node_id": leader_node_id,
        "nodes": nodes,
        "sessions": sessions,
        "deliveries": deliveries,
        "offline": offline,
        "scans": scans,
        "producing": producing,
        // Rolling complete output this node retains or is collecting. These
        // registries are process-private, so the list is this node's only;
        // the Activity card says so.
        "retained_output": if user.0.is_admin {
            serde_json::to_value(state.transcode.retained_output_snapshot())
                .map_err(|error| ApiError::Internal(error.to_string()))?
        } else {
            serde_json::json!([])
        },
        "retained_output_node": state.node_id,
        "trakt": {
            "configured": trakt.configured,
            "linked": linked,
            "syncing": trakt.syncing,
            "note": trakt.note,
        },
        "live_tv": live_tv,
        "dvr": dvr,
    });
    if clustered {
        response["activity_nodes"] = serde_json::to_value(activity_nodes(&state.node_id, &peers))
            .map_err(|error| ApiError::Internal(error.to_string()))?;
    }
    // Node ids are stable but name nothing: an operator reading this page
    // cannot tell which machine `5deeeebc-…` is. The roster already knows every
    // node's short hostname, so send the id -> hostname map once per response
    // and let the page label its rows from it.
    //
    // Present for every clustered admin read even when it is empty, so the
    // field's presence answers "may this reader see machine names" and nothing
    // else. Making an empty roster look identical to a refused one would leave
    // the gate untestable from the wire.
    if clustered && user.0.is_admin {
        response["node_hostnames"] = serde_json::to_value(&hostnames)
            .map_err(|error| ApiError::Internal(error.to_string()))?;
    }
    // The HDR10+ generation tally for the Work tab's background-read card.
    // An unavailable read leaves the card without its tally, never the page.
    if user.0.is_admin {
        if let Ok(counts) = state
            .store
            .hdr10plus_generation_counts(
                plurx_core::transcode::hdr10plus_scan::HDR10PLUS_GENERATION_VERSION,
            )
            .await
        {
            response["hdr10plus_generation"] = serde_json::to_value(counts)
                .map_err(|error| ApiError::Internal(error.to_string()))?;
        }
    }
    // Analysis is an operator concern: keep it out of ordinary household
    // responses, but make it a first-class part of the admin Activity page.
    // This is folded into the existing page read rather than making the web
    // client add a second polling loop beside /activity/detail.
    if user.0.is_admin {
        response["source_processed"] =
            serde_json::to_value(clustered_source_processed(source_processed, &peers))
                .map_err(|error| ApiError::Internal(error.to_string()))?;
        response["receiver_processed"] =
            serde_json::to_value(clustered_receiver_processed(receiver_processed, &peers))
                .map_err(|error| ApiError::Internal(error.to_string()))?;
        response["analysis"] = match super::analysis::activity_summary(&state).await {
            Ok(mut summary) => {
                summary["progress"] = serde_json::Value::Array(clustered_analysis_progress(
                    &state.node_id,
                    state.jobs.analysis_progress_snapshot(),
                    &peers,
                ));
                summary
            }
            Err(error) => {
                tracing::warn!(?error, "analysis summary unavailable for activity");
                serde_json::json!({
                    "available": false,
                    "paused": state.jobs.analysis_paused().await,
                })
            }
        };
    }
    // Every child process this node is running, with its priority class, what
    // it is for and whether the kernel honoured the class (plan P-02 §3.2):
    // hardware in use is visible here with a stop beside it. Operator-only,
    // like the analysis block, and this node's own children only.
    if user.0.is_admin {
        response["processes"] = serde_json::to_value(plurx_core::process::priority::running())
            .map_err(|error| ApiError::Internal(error.to_string()))?;
        let mut workers = clustered_workers(
            &state.node_id,
            super::internal_activity::local_workers(&state).await,
            &peers,
        );
        // Operations observations include learner workers. Keep live Activity
        // observations preferred; worker capacity never grants playback authority.
        for (node_id, observation) in cached_workers {
            workers.entry(node_id).or_insert(observation);
        }
        response["worker_observed_nodes"] =
            serde_json::to_value(workers.keys().collect::<Vec<_>>())
                .map_err(|error| ApiError::Internal(error.to_string()))?;
        response["workers"] =
            serde_json::to_value(workers).map_err(|error| ApiError::Internal(error.to_string()))?;
    }
    // Topology is operator detail: which node runs what, and which leads. A
    // household reader sees its rows, not the machines behind them.
    if !user.0.is_admin {
        if let Some(object) = response.as_object_mut() {
            for key in ["nodes", "local_node_id", "leader_node_id"] {
                object.remove(key);
            }
        }
    }
    Ok(Json(response))
}

/// DELETE /api/v1/activity/processes/{pid} (admin) — kill one child process
/// the Activity page lists.
///
/// Only a pid the launcher registered can be named, and the kill goes
/// through the pidfd taken at spawn, so a number that has since been reused
/// by an unrelated process cannot be hit. The child's owner sees an ordinary
/// exit: a playback producer's session reports it as it reports a crashed
/// encoder; an index pass or probe records an interrupted attempt and
/// retries it within its retry window (`ffmpeg::killed_externally`).
pub async fn stop_process(
    _admin: AdminUser,
    axum::extract::Path(pid): axum::extract::Path<u32>,
) -> Result<Json<serde_json::Value>, ApiError> {
    stop_process_here(pid).map(Json)
}

/// Kill one launcher-registered child of this process; see [`stop_process`].
pub(super) fn stop_process_here(pid: u32) -> Result<serde_json::Value, ApiError> {
    match plurx_core::process::priority::stop(pid) {
        Ok(true) => Ok(
            serde_json::json!({ "ok": true, "note": "stopped; its owner sees the process exit" }),
        ),
        Ok(false) => Err(ApiError::NotFound("process")),
        Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
            Err(ApiError::Conflict(error.to_string()))
        }
        Err(error) => Err(ApiError::Internal(error.to_string())),
    }
}

/// DELETE /api/v1/activity/producer (admin) — stop the pre-transcode pass.
///
/// A speculative pre-transcode stops after the title it is on rather than
/// mid-encode: the producer resumes from published segment boundaries, so a
/// clean stop keeps the part it has already made and a kill throws it away.
/// The next scheduled pass picks up from there. A copy or encoded output
/// preparation the same pass is running is cancelled at once instead, on this
/// node only; the title's next play may queue it again.
pub async fn stop_producer(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    stop_producer_here(&state).map(Json)
}

/// Stop this node's pre-transcode pass: the local half of
/// [`stop_producer`] and of the forwarded Activity control.
pub(crate) fn stop_producer_here(state: &AppState) -> Result<serde_json::Value, ApiError> {
    if !state.jobs.stop_producing() {
        return Err(ApiError::NotFound("producer"));
    }
    Ok(serde_json::json!({
        "ok": true,
        "note": "stopping: a pre-transcode finishes its current title first; \
                 an output preparation on this node is cancelled now"
    }))
}

/// DELETE /api/v1/activity/retained/:nonce (admin) — stop retaining one
/// rolling output on this node. A collection is abandoned and its links
/// released; a retained artifact nobody is reading goes to the collector.
/// 409 while a session reads it. Node-local, like the list it comes from.
pub async fn stop_retained_output(
    _admin: AdminUser,
    State(state): State<AppState>,
    axum::extract::Path(nonce): axum::extract::Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    release_retained_here(&state, &nonce).map(Json)
}

/// Release one retained output on this node; see [`stop_retained_output`].
pub(super) fn release_retained_here(
    state: &AppState,
    nonce: &str,
) -> Result<serde_json::Value, ApiError> {
    let nonce = uuid::Uuid::parse_str(nonce)
        .map_err(|_| ApiError::BadRequest("retained output id must be a uuid".into()))?;
    match state.transcode.release_retained_output(nonce) {
        crate::vodserve::retained::RetainedRelease::Released => Ok(serde_json::json!({
            "ok": true,
            "note": "released; it is no longer served, and the collector deletes it \
                     once nothing holds it (a published output waits for its producing \
                     session to end)"
        })),
        crate::vodserve::retained::RetainedRelease::Attached => Err(ApiError::Conflict(
            "a session is reading this output; stop the session first".into(),
        )),
        crate::vodserve::retained::RetainedRelease::Unknown => {
            Err(ApiError::NotFound("retained output"))
        }
    }
}

/// DELETE /api/v1/activity/sessions/:id (admin) — stop a transcode session.
pub async fn stop_session(
    _admin: AdminUser,
    State(state): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if id.starts_with("receiver-s-") {
        match state
            .sharing
            .receiver_starts
            .stop_processed_activity(std::sync::Arc::new(state.clone()), &id)
            .await
        {
            Ok(true) => return Ok(Json(serde_json::json!({ "ok": true }))),
            Err(()) => {
                return Err(ApiError::ServiceUnavailable(
                    "receiver Source End is still settling".to_owned(),
                ))
            }
            Ok(false) => {}
        }
        let peers = peer_activity(&state).await;
        let owner = receiver_processed_owner(&peers, &id).map_err(|_| {
            ApiError::ServiceUnavailable(
                "the receiver owner could not be resolved from current Activity".to_owned(),
            )
        })?;
        let Some(owner) = owner else {
            return Err(ApiError::NotFound("receiver processed session"));
        };
        return match state.peer_activity.stop_processed_on(owner, &id).await {
            Ok(StatusCode::NO_CONTENT) => Ok(Json(serde_json::json!({ "ok": true }))),
            Ok(StatusCode::NOT_FOUND) => Err(ApiError::NotFound("receiver processed session")),
            _ => Err(ApiError::ServiceUnavailable(
                "receiver Source End is still settling".to_owned(),
            )),
        };
    }
    if id.starts_with("source-s-") {
        match state.transcode.stop_source_session(&id).await {
            Ok(true) => return Ok(Json(serde_json::json!({ "ok": true }))),
            Err(_) => {
                return Err(ApiError::ServiceUnavailable(
                    "the shared stream is still closing".to_owned(),
                ))
            }
            Ok(false) => {}
        }
        let peers = peer_activity(&state).await;
        let owner = source_processed_owner(&peers, &id).map_err(|_| {
            ApiError::ServiceUnavailable(
                "the Source owner could not be resolved from current Activity".to_owned(),
            )
        })?;
        if let Some(owner) = owner {
            let status = state
                .peer_activity
                .stop_processed_on(owner, &id)
                .await
                .map_err(|_| {
                    ApiError::ServiceUnavailable(
                        "the Source node did not confirm the stop".to_owned(),
                    )
                })?;
            return match status {
                StatusCode::NO_CONTENT => Ok(Json(serde_json::json!({ "ok": true }))),
                StatusCode::NOT_FOUND => Err(ApiError::NotFound("shared stream")),
                StatusCode::SERVICE_UNAVAILABLE => Err(ApiError::ServiceUnavailable(
                    "the shared stream is still closing".to_owned(),
                )),
                _ => Err(ApiError::Internal(
                    "unexpected Source stop status".to_owned(),
                )),
            };
        }
        return Err(ApiError::NotFound("shared stream"));
    }
    stop_hls_session_here(state, &id).await.map(Json)
}

/// Stop one HLS or VOD session this node holds, by its capability or its
/// one-way `session_log_id`, with the admin terminal its player reports.
pub(super) async fn stop_hls_session_here(
    state: AppState,
    id: &str,
) -> Result<serde_json::Value, ApiError> {
    let mut candidates = state.transcode.active_session_ids().await;
    // VOD sessions live in their own registry; without them here the
    // Terminal::AdminStop arm is unreachable from its only intended caller.
    candidates.extend(state.transcode.vod_live_session_ids().await);
    let session_id = candidates
        .into_iter()
        .find(|session_id| session_id == id || crate::transcode::session_log_id(session_id) == id);
    let Some(session_id) = session_id else {
        return Err(ApiError::NotFound("session"));
    };
    let status = super::hls::release_with_terminal(
        state,
        session_id,
        crate::vodserve::Terminal::AdminStop,
        "stopped by admin",
    )
    .await;
    if status != StatusCode::NO_CONTENT {
        return Err(if status == StatusCode::SERVICE_UNAVAILABLE {
            ApiError::ServiceUnavailable(
                "the session stop is still being durably reconciled; retry shortly".to_owned(),
            )
        } else {
            ApiError::Internal(format!("unexpected session release status {status}"))
        });
    }
    Ok(serde_json::json!({ "ok": true }))
}

/// DELETE /api/v1/activity/offline/:id (admin) — cancel one visible package.
pub async fn stop_offline_package(
    _admin: AdminUser,
    State(state): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    stop_offline_here(&state, &id).await.map(Json)
}

/// Cancel one offline package this node is preparing or sending.
pub(super) async fn stop_offline_here(
    state: &AppState,
    id: &str,
) -> Result<serde_json::Value, ApiError> {
    let now = now_unix();
    let package = state
        .store
        .offline_activity_packages(&state.node_id, now, now.saturating_sub(65), 50)
        .await?
        .into_iter()
        .map(|row| row.package)
        .find(|package| package.id == id)
        .ok_or(ApiError::NotFound("offline package"))?;
    state.offline.cancel(id).await;
    if !state
        .store
        .delete_offline_package(id, package.user_id)
        .await?
    {
        return Err(ApiError::NotFound("offline package"));
    }
    state.offline.record_cancellation(&package);
    state.offline.forget_transfer(id);
    Ok(serde_json::json!({ "ok": true }))
}

/// Store-free substate available to the unauthenticated Prometheus handler.
/// Its fields expose only process-local counters and the background sample;
/// the handler cannot reach `AppState::store` through this type.
#[derive(Clone)]
pub(crate) struct MetricsState {
    clock: Arc<plurx_core::cluster::clock::ClusterClockGuard>,
    started_at: Instant,
    transcode: crate::transcode::TranscodeMetrics,
    integration: Arc<IntegrationMetrics>,
    offline: Arc<crate::offline::OfflineMetrics>,
    analysis: Arc<crate::state::AnalysisRuntimeMetrics>,
    node_id: String,
    store_metrics: StoreMetricsCache,
    cluster_observations: crate::cluster::Observations,
    blocked_gets: Arc<crate::waitpool::BlockedGetMetrics>,
    live_tv: Arc<crate::live_tv::LiveTvMetrics>,
    backup: Arc<crate::backup::BackupMetrics>,
    plex_census: Arc<super::PlexCensus>,
    start_attempts: Arc<crate::playstart::StartAttempts>,
    route_cache: Arc<crate::media_sessions::RouteCacheMetrics>,
    applied: plurx_core::store::AppliedViewMetrics,
    cluster_directory: crate::cluster::Directory,
    /// Node-local account labels for the Plex session gauge.
    plex_session_accounts: Vec<crate::plex_source::account::TokenSource>,
}

impl FromRef<AppState> for MetricsState {
    fn from_ref(state: &AppState) -> Self {
        Self {
            clock: state.cluster.clock(),
            started_at: state.started_at,
            transcode: state.transcode.metrics_handle(),
            integration: state.jobs.metrics_handle(),
            offline: state.offline.metrics_handle(),
            analysis: state.jobs.analysis_metrics_handle(),
            node_id: state.node_id.clone(),
            store_metrics: state.store_metrics.clone(),
            cluster_observations: state.cluster.observations(),
            // Taken per request, which `FromRef` is, so it addresses the pool
            // this node is actually serving from.
            blocked_gets: state.transcode.blocked_get_metrics_handle(),
            live_tv: state.live_tv.metrics_handle(),
            backup: state.backup.metrics(),
            plex_census: Arc::clone(&state.plex_census),
            start_attempts: Arc::clone(&state.start_attempts),
            route_cache: state.media_sessions.route_cache_metrics(),
            applied: state.applied.metrics_handle(),
            cluster_directory: state.cluster.directory(),
            plex_session_accounts: state.sharing.plex_sessions.by_account(),
        }
    }
}

fn render_passive_membership_metrics(
    view: plurx_core::cluster::membership_types::PassiveMembershipMetricsView,
) -> String {
    let mut out = format!(
        "# HELP plurx_cluster_replicated Whether this process is configured as a replicated cluster node.\n\
         # TYPE plurx_cluster_replicated gauge\n\
         plurx_cluster_replicated {}\n\
         # HELP plurx_cluster_membership_sample_valid Whether the cached membership and heartbeat sample is present and fresh.\n\
         # TYPE plurx_cluster_membership_sample_valid gauge\n\
         plurx_cluster_membership_sample_valid {}\n\
         # HELP plurx_cluster_membership_sample_errors_total Failed membership sample or local heartbeat attempts.\n\
         # TYPE plurx_cluster_membership_sample_errors_total counter\n\
         plurx_cluster_membership_sample_errors_total {}\n",
        u8::from(view.replicated),
        u8::from(view.valid),
        view.errors,
    );
    if let Some(age) = view.age_seconds {
        out.push_str(&format!(
            "# HELP plurx_cluster_membership_sample_age_seconds Age of the last complete membership sample.\n\
             # TYPE plurx_cluster_membership_sample_age_seconds gauge\n\
             plurx_cluster_membership_sample_age_seconds {age}\n"
        ));
    }
    let Some(sample) = view.sample else {
        return out;
    };
    let quorum_required = sample.voters / 2 + 1;
    let heartbeat_quorum_available = sample.heartbeat_fresh_voters >= quorum_required;
    out.push_str(&format!(
        "# HELP plurx_cluster_nodes Committed cluster nodes by role and heartbeat freshness.\n\
         # TYPE plurx_cluster_nodes gauge\n\
         plurx_cluster_nodes{{role=\"voter\",heartbeat=\"fresh\"}} {}\n\
         plurx_cluster_nodes{{role=\"voter\",heartbeat=\"stale\"}} {}\n\
         plurx_cluster_nodes{{role=\"learner\",heartbeat=\"all\"}} {}\n\
         # HELP plurx_cluster_quorum_required Voters required to form a Raft majority.\n\
         # TYPE plurx_cluster_quorum_required gauge\n\
         plurx_cluster_quorum_required {quorum_required}\n\
         # HELP plurx_cluster_heartbeat_quorum_available Whether heartbeat-fresh voters currently meet the majority count.\n\
         # TYPE plurx_cluster_heartbeat_quorum_available gauge\n\
         plurx_cluster_heartbeat_quorum_available {}\n\
         # HELP plurx_cluster_local_is_voter Whether this process is in the committed voter set.\n\
         # TYPE plurx_cluster_local_is_voter gauge\n\
         plurx_cluster_local_is_voter {}\n\
         # HELP plurx_cluster_removals_pending Durable membership-removal fences awaiting resolution.\n\
         # TYPE plurx_cluster_removals_pending gauge\n\
         plurx_cluster_removals_pending {}\n",
        sample.heartbeat_fresh_voters,
        sample.heartbeat_stale_voters,
        sample.learners,
        u8::from(heartbeat_quorum_available),
        u8::from(sample.local_is_voter),
        sample.removals_pending,
    ));
    out
}

fn render_passive_raft_metrics(
    view: plurx_core::cluster::replication_status::PassiveRaftMetricsView,
) -> String {
    let mut out = format!(
        "# HELP plurx_raft_metric_sample_valid Whether the named Raft sample is present and fresh.\n\
         # TYPE plurx_raft_metric_sample_valid gauge\n\
         plurx_raft_metric_sample_valid{{source=\"local\"}} {}\n\
         plurx_raft_metric_sample_valid{{source=\"watermark\"}} {}\n\
         # HELP plurx_raft_metric_sample_errors_total Rejected or closed samples from the named Raft source.\n\
         # TYPE plurx_raft_metric_sample_errors_total counter\n\
         plurx_raft_metric_sample_errors_total{{source=\"local\"}} {}\n\
         plurx_raft_metric_sample_errors_total{{source=\"watermark\"}} {}\n\
         # HELP plurx_raft_leader_changes_total Distinct known-leader changes observed by this process.\n\
         # TYPE plurx_raft_leader_changes_total counter\n\
         plurx_raft_leader_changes_total {}\n\
         # HELP plurx_raft_local_read_protocol_supported Whether the watermark source supports this binary's bounded local-read protocol.\n\
         # TYPE plurx_raft_local_read_protocol_supported gauge\n\
         plurx_raft_local_read_protocol_supported {}\n",
        u8::from(view.valid),
        u8::from(view.watermark_valid),
        view.errors,
        view.watermark_errors,
        view.leader_changes,
        u8::from(view.watermark_local_reads_supported),
    );
    if view.age_seconds.is_some() || view.watermark_age_millis.is_some() {
        out.push_str(
            "# HELP plurx_raft_metric_sample_age_seconds Age of the last successful sample from the named Raft source.\n\
             # TYPE plurx_raft_metric_sample_age_seconds gauge\n",
        );
        if let Some(age) = view.age_seconds {
            out.push_str(&format!(
                "plurx_raft_metric_sample_age_seconds{{source=\"local\"}} {age}\n"
            ));
        }
        if let Some(age_millis) = view.watermark_age_millis {
            out.push_str(&format!(
                "plurx_raft_metric_sample_age_seconds{{source=\"watermark\"}} {}.{:03}\n",
                age_millis / 1_000,
                age_millis % 1_000,
            ));
        }
    }
    if let Some(sample) = view.sample {
        out.push_str(&format!(
            "# HELP plurx_raft_current_term Current term observed from the local Raft watch.\n\
             # TYPE plurx_raft_current_term gauge\n\
             plurx_raft_current_term {}\n\
             # HELP plurx_raft_leader_known Whether the local Raft watch currently identifies a leader.\n\
             # TYPE plurx_raft_leader_known gauge\n\
             plurx_raft_leader_known {}\n\
             # HELP plurx_raft_is_leader Whether this process is the leader in the observed term.\n\
             # TYPE plurx_raft_is_leader gauge\n\
             plurx_raft_is_leader {}\n",
            sample.current_term,
            u8::from(sample.leader_known),
            u8::from(sample.is_leader),
        ));
        if let Some(index) = sample.last_applied_index {
            out.push_str(&format!(
                "# HELP plurx_raft_applied_index Last log index applied by this local state machine.\n\
                 # TYPE plurx_raft_applied_index gauge\n\
                 plurx_raft_applied_index {index}\n"
            ));
        }
    }
    if let Some(watermark) = view.watermark {
        out.push_str(&format!(
            "# HELP plurx_raft_commit_index Most recent quorum-confirmed database commit watermark.\n\
             # TYPE plurx_raft_commit_index gauge\n\
             plurx_raft_commit_index {}\n",
            watermark.committed_index,
        ));
        if let Some(lag) = watermark.apply_lag_entries {
            out.push_str(&format!(
                "# HELP plurx_raft_apply_lag_entries Quorum watermark minus the local applied index.\n\
                 # TYPE plurx_raft_apply_lag_entries gauge\n\
                 plurx_raft_apply_lag_entries {lag}\n"
            ));
        }
    }
    if let Some(snapshot) = view.snapshot_metrics {
        render_snapshot_metrics(&mut out, snapshot);
    }
    if let Some(bytes) = view.state_machine_bytes {
        out.push_str(&format!(
            "# HELP plurx_raft_state_machine_bytes Bytes occupied by each fixed local Raft state-machine component.\n\
             # TYPE plurx_raft_state_machine_bytes gauge\n\
             plurx_raft_state_machine_bytes{{file=\"db\"}} {}\n\
             plurx_raft_state_machine_bytes{{file=\"wal\"}} {}\n\
             plurx_raft_state_machine_bytes{{file=\"snapshots\"}} {}\n\
             plurx_raft_state_machine_bytes{{file=\"logs\"}} {}\n",
            bytes.db, bytes.wal, bytes.snapshots, bytes.logs,
        ));
    }
    out
}

fn render_snapshot_metrics(out: &mut String, snapshot: DbSnapshotMetricsSnapshot) {
    if let Some(required) = snapshot.required_storage_bytes {
        out.push_str(&format!(
            "# HELP plurx_raft_snapshot_required_storage_bytes Last target-local snapshot storage floor.\n\
             # TYPE plurx_raft_snapshot_required_storage_bytes gauge\n\
             plurx_raft_snapshot_required_storage_bytes {required}\n"
        ));
    }
    out.push_str(&format!(
        "# HELP plurx_raft_snapshot_deferrals_total Snapshot storage admission retries.\n\
         # TYPE plurx_raft_snapshot_deferrals_total counter\n\
         plurx_raft_snapshot_deferrals_total{{reason=\"storage\"}} {}\n",
        snapshot.storage_deferrals_total,
    ));
    out.push_str(
        "# HELP plurx_raft_snapshot_seconds Database Raft snapshot build and install duration.\n\
         # TYPE plurx_raft_snapshot_seconds histogram\n",
    );
    for (operation, outcome, histogram) in [
        ("build", "ok", snapshot.build_ok),
        ("build", "error", snapshot.build_error),
        ("install", "ok", snapshot.install_ok),
        ("install", "error", snapshot.install_error),
    ] {
        for (bound_nanos, count) in DB_SNAPSHOT_HISTOGRAM_BOUNDS_NANOS
            .iter()
            .zip(histogram.cumulative_buckets)
        {
            let label = prometheus_seconds_label(*bound_nanos);
            out.push_str(&format!(
                "plurx_raft_snapshot_seconds_bucket{{operation=\"{operation}\",outcome=\"{outcome}\",le=\"{label}\"}} {count}\n"
            ));
        }
        out.push_str(&format!(
            "plurx_raft_snapshot_seconds_bucket{{operation=\"{operation}\",outcome=\"{outcome}\",le=\"+Inf\"}} {}\n\
             plurx_raft_snapshot_seconds_sum{{operation=\"{operation}\",outcome=\"{outcome}\"}} {}.{:09}\n\
             plurx_raft_snapshot_seconds_count{{operation=\"{operation}\",outcome=\"{outcome}\"}} {}\n",
            histogram.count,
            histogram.sum_nanos / 1_000_000_000,
            histogram.sum_nanos % 1_000_000_000,
            histogram.count,
        ));
    }
}

/// Cluster facade B2: peer-directory reads by outcome. Loaded at scrape time
/// from atomics; no Store read, no timer.
fn render_cluster_directory_metrics(
    reads: plurx_core::cluster::membership_types::PeerDirectoryReadCounts,
) -> String {
    format!(
        "# HELP plurx_cluster_directory_reads_total Peer-directory reads by outcome: hit answered from the cached roster snapshot, reload a local read that replaced it, uncached a local read that could not be cached (no applied-mark stamp, or the roster moved during the read).\n\
         # TYPE plurx_cluster_directory_reads_total counter\n\
         plurx_cluster_directory_reads_total{{outcome=\"hit\"}} {}\n\
         plurx_cluster_directory_reads_total{{outcome=\"reload\"}} {}\n\
         plurx_cluster_directory_reads_total{{outcome=\"uncached\"}} {}\n",
        reads.hit, reads.reload, reads.uncached
    )
}

/// Playback-start E1a: the applied view's reads and the baseline it is sized
/// against. Loaded at scrape time from atomics; no Store read, no timer.
fn render_applied_view_metrics(
    observation: &plurx_core::store::AppliedViewObservation,
    wait: Option<&crate::cluster::ReadPoolWait>,
) -> String {
    let mut out = String::from(
        "# HELP plurx_applied_view_reads_total Applied-view reads by view and by what answered: view is this node's own replica (on SQLite, the only copy), authority a quorum read, with the reason the view could not answer.\n\
         # TYPE plurx_applied_view_reads_total counter\n",
    );
    for (view, source, reason, count) in &observation.reads {
        out.push_str(&format!(
            "plurx_applied_view_reads_total{{view=\"{view}\",source=\"{source}\",reason=\"{reason}\"}} {count}\n"
        ));
    }
    out.push_str(
        "# HELP plurx_applied_view_reloads_total Memo or route-cache reloads caused by an applied-view stamp that no longer matched, by view. view=settings counts settings-memo reloads, at most one per settings change a reader saw; view=route counts route-cache entries a moved route slot made stale, each followed by one local re-read. plurx_applied_view_table_changes_total is the upper bound per-table invalidation can reload at.\n\
         # TYPE plurx_applied_view_reloads_total counter\n",
    );
    for (view, count) in &observation.reloads {
        out.push_str(&format!(
            "plurx_applied_view_reloads_total{{view=\"{view}\"}} {count}\n"
        ));
    }
    if !observation.revisions.is_empty() {
        out.push_str(
            "# HELP plurx_applied_view_table_changes_total Applied entries that changed each view's table on this replica (the applied mark's revision). Per-table invalidation reloads a view at most this often.\n\
             # TYPE plurx_applied_view_table_changes_total counter\n",
        );
        for (view, revision) in &observation.revisions {
            out.push_str(&format!(
                "plurx_applied_view_table_changes_total{{view=\"{view}\"}} {revision}\n"
            ));
        }
    }
    out.push_str(&format!(
        "# HELP plurx_applied_view_proof Whether this node holds a serving proof the applied view can read under (always 1 on SQLite).\n\
         # TYPE plurx_applied_view_proof gauge\n\
         plurx_applied_view_proof{{mode=\"{}\"}} {}\n",
        observation.mode,
        u8::from(observation.proof_present),
    ));
    if let (Some(generation), Some(applied_index)) =
        (observation.generation, observation.applied_index)
    {
        out.push_str(&format!(
            "# HELP plurx_applied_view_image_stable Whether this replica's SQLite image is stable (0 while a snapshot is installed, and until restart after a failed restore).\n\
             # TYPE plurx_applied_view_image_stable gauge\n\
             plurx_applied_view_image_stable {}\n\
             # HELP plurx_applied_view_applied_index The last Raft log index whose effects this node's read pool can see.\n\
             # TYPE plurx_applied_view_applied_index gauge\n\
             plurx_applied_view_applied_index {applied_index}\n\
             # HELP plurx_applied_view_failed_replacements_total Snapshot restores that began and did not complete in this process.\n\
             # TYPE plurx_applied_view_failed_replacements_total counter\n\
             plurx_applied_view_failed_replacements_total {}\n",
            u8::from(generation & 1 == 0),
            observation.failed_replacements,
        ));
    }
    let Some(wait) = wait else {
        return out;
    };
    out.push_str(
        "# HELP plurx_hiqlite_read_pool_wait_seconds Time a local replicated-store query waited for a read-pool connection before it ran.\n\
         # TYPE plurx_hiqlite_read_pool_wait_seconds histogram\n",
    );
    for &(bound, count) in &wait.buckets {
        out.push_str(&format!(
            "plurx_hiqlite_read_pool_wait_seconds_bucket{{le=\"{}\"}} {count}\n",
            prometheus_seconds_label(bound)
        ));
    }
    out.push_str(&format!(
        "plurx_hiqlite_read_pool_wait_seconds_bucket{{le=\"+Inf\"}} {count}\n\
         plurx_hiqlite_read_pool_wait_seconds_sum {}.{:09}\n\
         plurx_hiqlite_read_pool_wait_seconds_count {count}\n",
        wait.sum_nanos / 1_000_000_000,
        wait.sum_nanos % 1_000_000_000,
        count = wait.count,
    ));
    out
}

/// Hiqlite patch 32: replies the SQLite writer produced after the Raft apply
/// or teardown that asked for them had stopped waiting. Fixed labels, loaded
/// from atomics at scrape time.
fn render_writer_abandoned_replies(
    rows: impl IntoIterator<Item = crate::cluster::WriterReplyObservation>,
) -> String {
    let mut rows = rows.into_iter().peekable();
    if rows.peek().is_none() {
        return String::new();
    }
    let mut out = String::from(
        "# HELP plurx_hiqlite_writer_abandoned_replies_total Replicated-store writer replies whose requester (a cancelled Raft apply, or a teardown) had stopped waiting, by request and by whether the abandoned result was an error. The write itself committed or rolled back as usual; an error's text is in the node log.\n\
         # TYPE plurx_hiqlite_writer_abandoned_replies_total counter\n",
    );
    for row in rows {
        out.push_str(&format!(
            "plurx_hiqlite_writer_abandoned_replies_total{{request=\"{request}\",outcome=\"ok\"}} {}\n\
             plurx_hiqlite_writer_abandoned_replies_total{{request=\"{request}\",outcome=\"error\"}} {}\n",
            row.ok,
            row.error,
            request = row.request,
        ));
    }
    out
}

fn prometheus_seconds_label(nanos: u64) -> String {
    let whole = nanos / 1_000_000_000;
    let remainder = nanos % 1_000_000_000;
    if remainder == 0 {
        return whole.to_string();
    }
    let mut fraction = format!("{remainder:09}");
    while fraction.ends_with('0') {
        fraction.pop();
    }
    format!("{whole}.{fraction}")
}

fn render_store_metrics(view: StoreMetricsView) -> String {
    let mut out = format!(
        "# HELP plurx_store_metrics_sample_valid Whether the Store-backed gauge sample is present and fresh.\n\
         # TYPE plurx_store_metrics_sample_valid gauge\n\
         plurx_store_metrics_sample_valid {}\n\
         # HELP plurx_store_metrics_sample_errors_total Failed Store-backed gauge samples.\n\
         # TYPE plurx_store_metrics_sample_errors_total counter\n\
         plurx_store_metrics_sample_errors_total {}\n",
        u8::from(view.valid),
        view.errors,
    );
    if let Some(age) = view.age_seconds {
        out.push_str(&format!(
            "# HELP plurx_store_metrics_sample_age_seconds Age of the last complete Store-backed gauge sample.\n\
             # TYPE plurx_store_metrics_sample_age_seconds gauge\n\
             plurx_store_metrics_sample_age_seconds {age}\n"
        ));
    }
    let Some(sample) = view.sample else {
        return out;
    };
    let offline = sample.offline;
    let (pending, ok, failed) = sample.watched_outbox;
    out.push_str(&format!(
        "# HELP plurx_libraries_total Configured libraries.\n\
         # TYPE plurx_libraries_total gauge\n\
         plurx_libraries_total {}\n\
         # HELP plurx_users_total Registered users.\n\
         # TYPE plurx_users_total gauge\n\
         plurx_users_total {}\n\
         # HELP plurx_offline_packages Durable offline packages by state.\n\
         # TYPE plurx_offline_packages gauge\n\
         plurx_offline_packages{{state=\"queued\"}} {}\n\
         plurx_offline_packages{{state=\"preparing\"}} {}\n\
         plurx_offline_packages{{state=\"ready\"}} {}\n\
         plurx_offline_packages{{state=\"failed\"}} {}\n\
         # HELP plurx_offline_bytes Package bytes by state, actual when ready and reserved otherwise.\n\
         # TYPE plurx_offline_bytes gauge\n\
         plurx_offline_bytes{{state=\"queued\"}} {}\n\
         plurx_offline_bytes{{state=\"preparing\"}} {}\n\
         plurx_offline_bytes{{state=\"ready\"}} {}\n\
         plurx_offline_bytes{{state=\"failed\"}} {}\n\
         # HELP plurx_offline_active_leases Unexpired leases for ready offline packages.\n\
         # TYPE plurx_offline_active_leases gauge\n\
         plurx_offline_active_leases {}\n\
         # HELP plurx_cache_pinned_bytes Completed cache bytes protected by offline packages.\n\
         # TYPE plurx_cache_pinned_bytes gauge\n\
         plurx_cache_pinned_bytes{{reason=\"offline\"}} {}\n\
         # HELP plurx_watched_outbox Watched notifications queued for Curator, by state.\n\
         # TYPE plurx_watched_outbox gauge\n\
         plurx_watched_outbox{{status=\"pending\"}} {pending}\n\
         plurx_watched_outbox{{status=\"ok\"}} {ok}\n\
         plurx_watched_outbox{{status=\"failed\"}} {failed}\n",
        sample.libraries,
        sample.users,
        offline.queued,
        offline.preparing,
        offline.ready,
        offline.failed,
        offline.queued_bytes,
        offline.preparing_bytes,
        offline.ready_bytes,
        offline.failed_bytes,
        offline.active_leases,
        offline.pinned_bytes,
    ));
    use plurx_core::store::background_jobs::{JOB_METRIC_KINDS, JOB_METRIC_STATES};
    out.push_str("# HELP plurx_background_jobs Retained durable computations by kind and state.\n\
        # TYPE plurx_background_jobs gauge\n\
        # HELP plurx_background_job_oldest_age_seconds Age of the oldest retained computation in each class.\n\
        # TYPE plurx_background_job_oldest_age_seconds gauge\n");
    for (kind_index, kind) in JOB_METRIC_KINDS.iter().enumerate() {
        for (state_index, state) in JOB_METRIC_STATES.iter().enumerate() {
            let slot = kind_index * JOB_METRIC_STATES.len() + state_index;
            out.push_str(&format!(
                "plurx_background_jobs{{kind=\"{kind}\",state=\"{state}\"}} {}\n\
                 plurx_background_job_oldest_age_seconds{{kind=\"{kind}\",state=\"{state}\"}} {}\n",
                sample.background_jobs.counts[slot],
                sample.background_jobs.oldest_age_seconds[slot]
            ));
        }
    }
    out.push_str(&format!(
        "# HELP plurx_background_resource_reservations Unexpired shared admission reservations.\n\
         # TYPE plurx_background_resource_reservations gauge\n\
         plurx_background_resource_reservations{{resource_class=\"source_io\"}} {}\n\
         # HELP plurx_background_source_recovery_pending Source leases still present 180 s after their expiry (the lease sweep is not running).\n\
         # TYPE plurx_background_source_recovery_pending gauge\n\
         plurx_background_source_recovery_pending {}\n\
         # HELP plurx_background_legacy_pending Sealed legacy interests awaiting bounded import.\n\
         # TYPE plurx_background_legacy_pending gauge\n\
         plurx_background_legacy_pending {}\n",
        sample.background_jobs.source_io_reservations, sample.background_jobs.source_recovery_pending, sample.background_jobs.legacy_pending,
    ));
    out.push_str(
        "# HELP plurx_source_leases This node's source leases (readers of original media) by holder kind.\n\
         # TYPE plurx_source_leases gauge\n",
    );
    for (kind, count) in plurx_core::store::background_jobs::SOURCE_LEASE_KINDS
        .iter()
        .zip(sample.background_jobs.source_leases)
    {
        // Every Store gauge here is this node's (the scrape target names it).
        out.push_str(&format!("plurx_source_leases{{kind=\"{kind}\"}} {count}\n"));
    }
    out.push_str(&format!(
        "# HELP plurx_source_readers_per_root_default Configured default maintenance readers per source root.\n\
         # TYPE plurx_source_readers_per_root_default gauge\n\
         plurx_source_readers_per_root_default {}\n\
         # HELP plurx_source_lease_schema_version Source lease schema: 2 expanded (v1 objects kept for older binaries), 3 contracted.\n\
         # TYPE plurx_source_lease_schema_version gauge\n\
         plurx_source_lease_schema_version {}\n",
        sample.background_jobs.source_readers_per_root,
        sample.background_jobs.source_lease_schema_version,
    ));
    let analysis = sample.analysis;
    out.push_str(
        "# HELP plurx_analysis_queue_depth Durable analysis jobs by state, component, priority, and trigger.\n\
         # TYPE plurx_analysis_queue_depth gauge\n\
         # HELP plurx_analysis_queue_oldest_age_seconds Age of the oldest durable analysis job in each class.\n\
         # TYPE plurx_analysis_queue_oldest_age_seconds gauge\n",
    );
    for (component_index, component) in plurx_core::store::ANALYSIS_METRIC_COMPONENTS
        .iter()
        .enumerate()
    {
        for (state_index, state) in plurx_core::store::ANALYSIS_METRIC_STATES.iter().enumerate() {
            for (priority_index, priority) in plurx_core::store::ANALYSIS_METRIC_PRIORITIES
                .iter()
                .enumerate()
            {
                for (trigger_index, trigger) in plurx_core::store::ANALYSIS_METRIC_TRIGGERS
                    .iter()
                    .enumerate()
                {
                    let slot = ((component_index
                        * plurx_core::store::ANALYSIS_METRIC_STATES.len()
                        + state_index)
                        * plurx_core::store::ANALYSIS_METRIC_PRIORITIES.len()
                        + priority_index)
                        * plurx_core::store::ANALYSIS_METRIC_TRIGGERS.len()
                        + trigger_index;
                    out.push_str(&format!(
                        "plurx_analysis_queue_depth{{state=\"{state}\",component=\"{component}\",priority=\"{priority}\",trigger=\"{trigger}\"}} {}\n\
                         plurx_analysis_queue_oldest_age_seconds{{state=\"{state}\",component=\"{component}\",priority=\"{priority}\",trigger=\"{trigger}\"}} {}\n",
                        analysis.queue_depth[slot], analysis.queue_oldest_age_seconds[slot]
                    ));
                }
            }
        }
    }
    out.push_str(
        "# HELP plurx_analysis_lifecycle_total Durable analysis lifecycle events by typed reason.\n\
         # TYPE plurx_analysis_lifecycle_total counter\n",
    );
    for (slot, (event, reason)) in plurx_core::store::ANALYSIS_LIFECYCLE_METRICS
        .iter()
        .enumerate()
    {
        out.push_str(&format!(
            "plurx_analysis_lifecycle_total{{event=\"{event}\",reason=\"{reason}\"}} {}\n",
            analysis.lifecycle_counts[slot]
        ));
    }
    if let Some(report) = view.queue_health {
        out.push_str(
            "# HELP plurx_analysis_queue_health Whether the fragment-index queue is producing, fleet-wide: one series is 1, the rest 0.\n\
             # TYPE plurx_analysis_queue_health gauge\n",
        );
        for verdict in plurx_core::store::ANALYSIS_QUEUE_VERDICTS {
            out.push_str(&format!(
                "plurx_analysis_queue_health{{verdict=\"{verdict}\"}} {}\n",
                u8::from(verdict == report.verdict.as_str())
            ));
        }
        out.push_str(
            "# HELP plurx_analysis_queue_ready_24h Fragment-index jobs that reached ready in the last 24 hours, fleet-wide.\n\
             # TYPE plurx_analysis_queue_ready_24h gauge\n\
             # HELP plurx_analysis_queue_attempt_limit_24h Fragment-index jobs that exhausted their retry budget in the last 24 hours, fleet-wide.\n\
             # TYPE plurx_analysis_queue_attempt_limit_24h gauge\n\
             # HELP plurx_analysis_queue_claimed_24h Fragment-index jobs the queue picked up in the last 24 hours, fleet-wide.\n\
             # TYPE plurx_analysis_queue_claimed_24h gauge\n\
             # HELP plurx_analysis_queue_claimable Fragment-index jobs queued and past their retry wait: work the queue could take right now.\n\
             # TYPE plurx_analysis_queue_claimable gauge\n\
             # HELP plurx_analysis_queue_running_past_lease Fragment-index jobs sitting running past a lease nobody renewed.\n\
             # TYPE plurx_analysis_queue_running_past_lease gauge\n\
             # HELP plurx_analysis_queue_eligible Due fragment-index work some live engine can claim now (queued jobs plus compatible pre-worker requests).\n\
             # TYPE plurx_analysis_queue_eligible gauge\n\
             # HELP plurx_analysis_queue_waiting Fragment-index work inside a retry wait: pre-worker requests and queued worker jobs.\n\
             # TYPE plurx_analysis_queue_waiting gauge\n\
             # HELP plurx_analysis_queue_incompatible Due pre-worker fragment-index requests nobody can claim: no live worker runs their engine digest, or their target was removed.\n\
             # TYPE plurx_analysis_queue_incompatible gauge\n\
             # HELP plurx_analysis_queue_claims_since_start Claims this process has watched, since it started. Shared with skip-marker work.\n\
             # TYPE plurx_analysis_queue_claims_since_start gauge\n\
             # HELP plurx_analysis_queue_lease_losses_since_start Lost leases this process has watched, since it started.\n\
             # TYPE plurx_analysis_queue_lease_losses_since_start gauge\n",
        );
        out.push_str(&format!(
            "plurx_analysis_queue_ready_24h {}\n\
             plurx_analysis_queue_attempt_limit_24h {}\n\
             plurx_analysis_queue_claimed_24h {}\n\
             plurx_analysis_queue_claimable {}\n\
             plurx_analysis_queue_running_past_lease {}\n\
             plurx_analysis_queue_eligible {}\n\
             plurx_analysis_queue_waiting {}\n\
             plurx_analysis_queue_incompatible {}\n\
             plurx_analysis_queue_claims_since_start {}\n\
             plurx_analysis_queue_lease_losses_since_start {}\n",
            report.health.ready_24h,
            report.health.attempt_limit_24h,
            report.health.claimed_24h,
            report.health.claimable,
            report.health.running_past_lease,
            report.health.eligible,
            report.health.waiting,
            report.health.incompatible,
            report.claims_since_start,
            report.lease_losses_since_start,
        ));
    }
    out.push_str(
        "# HELP plurx_analysis_queue_failed_by_code Failed analysis rows by last error code (bounded; unlisted codes count as other).\n\
         # TYPE plurx_analysis_queue_failed_by_code gauge\n",
    );
    for (slot, code) in plurx_core::store::ANALYSIS_FAILURE_CODES.iter().enumerate() {
        out.push_str(&format!(
            "plurx_analysis_queue_failed_by_code{{code=\"{code}\"}} {}\n",
            analysis.failed_by_code[slot]
        ));
    }
    out.push_str(
        "# HELP plurx_analysis_markers Current persisted marker count by semantic evidence.\n\
         # TYPE plurx_analysis_markers gauge\n",
    );
    for (kind_index, kind) in plurx_core::store::ANALYSIS_MARKER_KINDS.iter().enumerate() {
        for (provenance_index, provenance) in plurx_core::store::ANALYSIS_MARKER_PROVENANCE
            .iter()
            .enumerate()
        {
            for (confidence_index, confidence) in plurx_core::store::ANALYSIS_MARKER_CONFIDENCE
                .iter()
                .enumerate()
            {
                let slot = (kind_index * plurx_core::store::ANALYSIS_MARKER_PROVENANCE.len()
                    + provenance_index)
                    * plurx_core::store::ANALYSIS_MARKER_CONFIDENCE.len()
                    + confidence_index;
                out.push_str(&format!(
                    "plurx_analysis_markers{{kind=\"{kind}\",provenance=\"{provenance}\",confidence=\"{confidence}\"}} {}\n",
                    analysis.marker_counts[slot]
                ));
            }
        }
    }
    out
}

/// GET /metrics — Prometheus text exposition (unauthenticated; counts only).
pub(crate) async fn metrics(
    State(state): State<MetricsState>,
) -> impl axum::response::IntoResponse {
    let uptime = state.started_at.elapsed().as_secs();
    // Settle every start attempt past its deadline before the counters are
    // read, so an idle node still reports the last one that was abandoned
    // (C-08 M5 row 4). In memory only: no Store read on a scrape.
    state.start_attempts.sweep(Instant::now());
    let (sessions, active_cache_entries) = state.transcode.snapshot();
    let decode_fact_metrics = state.transcode.decode_facts_prometheus();
    let store_metrics = render_store_metrics(state.store_metrics.snapshot());
    let raft_metrics = render_passive_raft_metrics(state.cluster_observations.raft())
        + &render_applied_view_metrics(
            &state.applied.observation(),
            state.cluster_observations.read_pool_wait().as_ref(),
        )
        + &render_writer_abandoned_replies(state.cluster_observations.writer_replies())
        + &render_cluster_directory_metrics(state.cluster_directory.reads())
        + &state
            .cluster_observations
            .timing_prometheus(state.started_at.elapsed());
    let membership_metrics =
        render_passive_membership_metrics(state.cluster_observations.members());
    let process_metrics = format!(
        "# HELP plurx_cache_protected_entries Cache entries protected from housekeeping by active playback.\n\
         # TYPE plurx_cache_protected_entries gauge\n\
         plurx_cache_protected_entries{{reason=\"active_playback\"}} {active_cache_entries}\n{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}",
        state.offline.prometheus(),
        crate::watched::prometheus(),
        crate::library_search::prometheus(),
        // Every child by priority class (plan P-02 §3.2): what this node's
        // hardware is being spent on, and whether the kernel honoured it.
        plurx_core::process::priority::prometheus(),
        state.cluster_observations.replicated_store_prometheus(),
        plurx_core::store::prometheus_sqlite_health(),
        crate::store_result::prometheus(),
        plurx_core::scan::prometheus_scan_walk(),
        plurx_core::metadata::prometheus_provider_requests(),
        super::internal_activity::prometheus_cluster_activity(),
        super::prometheus_handler_deadlines(),
        crate::ffmpeg::engine_attestation_prometheus(),
        super::prometheus_http_store_attribution(),
        state.plex_census.prometheus(),
        super::prometheus_http_request_metrics(),
        crate::panics::prometheus_panics(),
        crate::state::fragment_index_validation_prometheus() + &super::browse::detail_projection_prometheus(),
        crate::subtitle_source::prometheus() + &crate::subtitle_translation::ttfc::prometheus() + &crate::background_jobs::prometheus() + &crate::background_jobs::analysis_reconcile::prometheus() + &plurxd_media_core::peer_attestation::prometheus() + &crate::state::analysis_completed_prometheus(&state.node_id) + &state.clock.prometheus() + &crate::source_custody::launch_prometheus(),
    );
    let process_metrics = process_metrics
        + &super::shared_source_playback::source_start_refusals_prometheus()
        + &crate::plex_source::metrics::prometheus(&state.plex_session_accounts);
    let analysis_runtime_metrics = state.analysis.prometheus(&state.node_id);
    let live_tv_metrics = state.live_tv.prometheus();
    let backup_metrics = state.backup.prometheus();
    let codec_qualification_metrics = state.transcode.codec_qualification_prometheus();

    // Integration counters (plan P6). Scans by what asked for them, and how
    // many times another application has called in at all — the pair that
    // answers "is the fast path actually being used, or is the scheduled
    // sweep quietly carrying everything?".
    let (by_trigger, notifications) = state.integration.snapshot();
    let mut scans = String::from(
        "# HELP plurx_scan_total Library scans started, by what asked for one.\n\
         # TYPE plurx_scan_total counter\n",
    );
    for (trigger, count) in by_trigger {
        scans.push_str(&format!(
            "plurx_scan_total{{trigger=\"{trigger}\"}} {count}\n"
        ));
    }
    scans.push_str(&format!(
        "# HELP plurx_notify_received_total Scan requests received from other applications.\n\
         # TYPE plurx_notify_received_total counter\n\
         plurx_notify_received_total {notifications}\n"
    ));
    scans.push_str(&plurx_core::scan::prometheus_probe_outcomes());
    // Reads atomics only. A hung media mount shows here as in-flight calls
    // pinned while this scrape still answers.
    scans.push_str(&plurx_core::media_io::prometheus());

    let body = format!(
        "# HELP plurx_build_info Build information.\n\
         # TYPE plurx_build_info gauge\n\
         plurx_build_info{{version=\"{version}\",build=\"{build}\"}} 1\n\
         # HELP plurx_uptime_seconds Seconds since this node started.\n\
         # TYPE plurx_uptime_seconds gauge\n\
         plurx_uptime_seconds {uptime}\n\
         # HELP plurx_transcode_sessions_active Live transcode sessions.\n\
         # TYPE plurx_transcode_sessions_active gauge\n\
         plurx_transcode_sessions_active {sessions}\n\
        {scans}{store_metrics}{analysis_runtime_metrics}{membership_metrics}{raft_metrics}{process_metrics}{codec_qualification_metrics}{decode_fact_metrics}{auth_revocation_metrics}{login_metrics}{live_tv_metrics}{backup_metrics}{library_channel_metrics}{jellyfin_metrics}{takeover_metrics}{control_metrics}{playback_metrics}{availability_metrics}{blocked_get_metrics}{live_recovery_metrics}{probe_reporter_metrics}{interlace_metrics}{artwork_metrics}",
        version = crate::version::SEMVER,
        build = crate::version::BUILD,
        // The takeover statics, then this node's route-cache instrumentation
        // (C-07 M5): atomics on the coordinator, so no lock and no Store read.
        takeover_metrics = crate::media_sessions::prometheus()
            + &state.route_cache.prometheus()
            + &crate::media_pool::prometheus_remote_placements()
            + &crate::cluster_features::prometheus(),
        control_metrics = crate::playback_control::prometheus(),
        playback_metrics = crate::telemetry::prometheus(),
        availability_metrics = crate::availability::prometheus(),
        // The retained live-HLS engine spends real encode time. Zero on a node
        // whose VOD coverage is complete, which is the number that says the
        // fallback can be turned off.
        live_recovery_metrics = crate::transcode::live_recovery_prometheus(),
        // A held source admitted on its media facts passed the weaker of the
        // two comparisons this server can make. Zero is the number that says
        // every scan in this library was written by the build serving it.
        probe_reporter_metrics = crate::ffmpeg::reporter_drift_prometheus(),
        auth_revocation_metrics = super::extract::prometheus_auth_revocations(),
        login_metrics =
            super::auth::prometheus_login_attempts() + &super::device_sign_ins::prometheus(),
        interlace_metrics = crate::decode_facts::interlace_prometheus(),
        // Node-wide statics, so this reads no lock a live segment GET can
        // hold and no `VodServe` handle that a cluster boot may have replaced.
        blocked_get_metrics = state.blocked_gets.prometheus(),
        codec_qualification_metrics = codec_qualification_metrics,
        live_tv_metrics = live_tv_metrics,
        library_channel_metrics = crate::http::library_channels::prometheus(),
        jellyfin_metrics = crate::http::jellyfin::prometheus(),
        artwork_metrics = crate::http::images::prometheus(),
    );
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4",
        )],
        body,
    )
}

#[cfg(test)]
mod tests;
