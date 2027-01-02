//! B owns its relay attempt independently of HTTP waiters.
use super::shared_request_budget::{self as budget, Budget};
use super::{hls::StartResponse, sharing_playback_wire::project_shared_start_with_receiver};
use crate::sharing_client::persistence::{Contact, LiveRetry};
use crate::state::{clock_ms, AppState};
use plurx_core::{
    domain::{MediaSessionActivation, MediaSessionRequestClaim, MEDIA_SESSION_PUBLICATION_BLOCKED},
    playback_principal::PlaybackPrincipal,
    secrets::SharingSecretPurpose,
    sharing_receiver_sessions::{
        ReceiverPendingRenewal, ReceiverSessionIntent, ReceiverSourceAttachment,
        ReceiverSourceBinding, ReceiverSourceOwner, ReceiverSourcePublication,
        ReceiverSourceRenewal, ReceiverSourceWrite,
    },
};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;
#[path = "shared_receiver_control.rs"]
mod control;
#[path = "shared_receiver_join.rs"]
mod join;
use plurxd_app::sharing_client::{ChannelRequest, ChannelResource, SourceChannel, SourceChannels};
#[path = "shared_receiver_retirement.rs"]
mod retirement;
pub(crate) use retirement::receiver_recovery_loop;
#[path = "shared_receiver_direct.rs"]
mod direct;
#[path = "shared_receiver_forwarding.rs"]
pub(crate) mod forwarding;
#[path = "shared_receiver_ingress_custody.rs"]
mod ingress_custody;
#[path = "shared_receiver_successor.rs"]
mod successor;
pub(crate) use super::shared_receiver_refusal::peer_failure;
use super::shared_receiver_refusal::{
    ReceiverSourceStartError, ReceiverStartReason, ReceiverStartStep,
};
use direct::receiver_direct_actor;
use ingress_custody::{
    ack_owner, receiver_forward_admit, receiver_forward_cleanup_tuple,
    receiver_forward_reconcile_cleanup, register_owner, validate_forward_ingress, validate_owner,
};
pub(crate) fn internal_forwarding_router() -> axum::Router<AppState> {
    forwarding::internal_router()
}

/// Shared direct play on the public media group, beside the Shared start:
/// GET/HEAD bytes for the exact B session bound to this file alias.
pub(crate) fn direct_router() -> axum::Router<AppState> {
    axum::Router::new().route(
        "/shared/imports/{import}/files/{locator}/direct",
        axum::routing::get(direct::receiver_direct).head(direct::receiver_direct),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReceiverStartError {
    Unavailable,
    Capacity,
    Conflict,
    /// A custody, control or cleanup exchange with no confirming answer. A
    /// Start never ends on it: see `as_start_result`.
    Unresolved,
    /// A named, affirmative refusal: what a Start's failed step answers.
    Refused(ReceiverStartReason),
    /// The store could not answer (a read erred or timed out), or answered
    /// absent for a time or lease term: an outage of this node, resolved
    /// through `UnknownSpan`, never a revocation.
    Unknown,
    /// The Source could not be reached or was busy. Not this node's outage;
    /// the owner retries inside its lease.
    PeerUnavailable,
    LiveRetry(LiveRetry),
    LiveTerminal(crate::sharing_client::persistence::Terminal),
    /// This owner is already stopping or retiring; nothing to decide.
    Ending,
    Deadline,
    Unsupported,
    DolbyVisionUnsupported,
    /// The Source refused the title itself with this typed 422 code, which
    /// the viewer is answered with as it is.
    SourceRefused(&'static str),
    /// Not published yet, with the typed retry a local create gives: the
    /// Source's own answer passed through, or the viewer's clock running out
    /// at B. The attempt lives on, and the same `request_id` rejoins it.
    NotYet(crate::sharing_client::StartRetry),
    /// One resource is waiting for admission; the published session remains live.
    ResourceBusy {
        retry_after_secs: u64,
    },
}
/// Why an exact receiver read came back empty. Inside this owner's own lease
/// only a non-temporal fact can make it empty (a revoked grant, a logout, a
/// removed import or a replaced owner): affirmative. Once the lease has
/// passed, the lease itself is the likelier cause (its renewals failed while
/// the store could not answer): unknown, and an outage once the grace is
/// spent.
pub(crate) fn absence(
    owner: &plurx_core::sharing_receiver_sessions::ReceiverSourceOwner,
) -> ReceiverStartError {
    if owner.now_ms >= owner.lease_expires_at_ms {
        ReceiverStartError::Unknown
    } else {
        ReceiverStartReason::AuthorityAbsent.into()
    }
}
/// [`absence`] while a renewal may have committed unseen: the route may carry
/// the pending lease the reads did not find, so emptiness is unknown.
pub(crate) fn absence_given(
    owner: &plurx_core::sharing_receiver_sessions::ReceiverSourceOwner,
    pending: Option<i64>,
) -> ReceiverStartError {
    if pending.is_some() {
        ReceiverStartError::Unknown
    } else {
        absence(owner)
    }
}
/// How long a connection monitor sleeps for its time term: just past the
/// deadline (the lease and login comparisons are strict), or one second
/// without one.
fn until_past(deadline_ms: Option<i64>, now_ms: i64) -> Duration {
    deadline_ms.map_or(Duration::from_secs(1), |deadline| {
        Duration::from_millis(
            u64::try_from(deadline.saturating_sub(now_ms))
                .unwrap_or(0)
                .saturating_add(1),
        )
    })
}

/// Whether the time term has lapsed, so a deadline wake must look.
fn lapsed(deadline_ms: Option<i64>, now_ms: i64) -> bool {
    deadline_ms.is_none_or(|deadline| now_ms > deadline)
}

/// The tables a receiver connection's authority rests on (A6 M3): the
/// original login (`tokens`, deletes only; its idle expiry is a time term),
/// the switch and token policy (`settings`), the import, viewer and
/// assignment, and the sharing identity. The binding and delivery rows are
/// rewritten by every renewal and are covered by the owner and the lease.
const RECEIVER_CONNECTION_WATCH: &[&str] = &[
    "tokens",
    "settings",
    "sharing_imports",
    "sharing_viewers",
    "sharing_assignments",
    "sharing_identity",
];

/// How a receiver owner reads one look at its delivery authority.
pub(crate) fn delivery_observation<T>(
    looked: &Result<T, ReceiverStartError>,
) -> crate::sharing::SharingObservation {
    use crate::sharing::SharingObservation;
    match looked {
        Ok(_) => SharingObservation::Current,
        Err(ReceiverStartError::Unknown) => SharingObservation::Unknown,
        Err(ReceiverStartError::Ending) => SharingObservation::Ending,
        Err(_) => SharingObservation::Revoked,
    }
}
/// A failed exchange after negotiation is transient unless the live
/// decoder positively identified a terminal answer. Legacy peers retain
/// the original status classification.
fn live_failure(negotiated: bool, error: crate::sharing_client::PeerError) -> ReceiverStartError {
    use crate::sharing_client::PeerError;
    match error {
        PeerError::LiveRetry(_) | PeerError::LiveTerminal(_) => peer_failure(error),
        _ if negotiated => ReceiverStartError::PeerUnavailable,
        _ => peer_failure(error),
    }
}

fn wait_timeout(wait: &budget::SourceWait) -> ReceiverStartError {
    if wait.active() {
        ReceiverStartError::PeerUnavailable
    } else {
        ReceiverStartError::Unknown
    }
}

pub(super) fn retry_response(retry: LiveRetry) -> axum::response::Response {
    use axum::{
        http::{header, StatusCode},
        response::IntoResponse,
    };
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (
                header::RETRY_AFTER,
                retry.retry_after_ms.div_ceil(1000).to_string(),
            ),
            (header::CACHE_CONTROL, "no-store".into()),
        ],
        axum::Json(serde_json::json!({"code":retry.code(), "retry_after_ms":retry.retry_after_ms})),
    )
        .into_response()
}

pub(super) fn resource_busy_response(retry_after_secs: u64) -> super::error::ApiError {
    super::error::ApiError::TypedRetry {
        status: axum::http::StatusCode::TOO_MANY_REQUESTS,
        code: "sharing_resource_busy",
        message: "The shared playback resource is still preparing".into(),
        retry_after_seconds: retry_after_secs,
    }
}
/// One line for a Start that ended: by its owner, or as a viewer was told.
/// One that was stopped (the viewer left, or started something else), or that
/// was told "not yet", is expected and is not a warning.
pub(super) fn log_start_refusal(
    answered: &'static str,
    step: ReceiverStartStep,
    error: ReceiverStartError,
) {
    let (source_status, source_code, source_stage) = match error {
        ReceiverStartError::Refused(ReceiverStartReason::SourceFailed {
            status,
            code,
            stage,
        }) => (Some(status), Some(code), stage),
        ReceiverStartError::SourceRefused(code) => (Some(422), Some(code), None),
        _ => (None, None, None),
    };
    let (step, reason) = (step.name(), error.reason());
    if matches!(
        error,
        ReceiverStartError::Refused(ReceiverStartReason::Stopped) | ReceiverStartError::NotYet(_)
    ) {
        tracing::info!(target: "plurx::sharing", answered, step, reason, "receiver Start ended");
    } else {
        tracing::warn!(target: "plurx::sharing", answered, step, reason, source_status, source_code, source_stage, "receiver Start refused");
    }
}
fn log_source_status_peer_failure(stage: &'static str, error: crate::sharing_client::PeerError) {
    log_source_peer_failure("status", stage, error);
}
/// What the Source answered when this receiver is about to tell its viewer
/// only "unresolved". The viewer's message cannot tell one Source refusal
/// from another; this line can.
pub(super) fn log_source_peer_failure(
    operation: &'static str,
    stage: &'static str,
    error: crate::sharing_client::PeerError,
) {
    use crate::sharing_client::PeerError;
    // The Source's failing stage, a closed identifier, when it named one.
    let source_stage = match &error {
        PeerError::SourceRefused { stage, .. } | PeerError::SourceFailed { stage, .. } => *stage,
        _ => None,
    };
    let (error_class, http_status) = match error {
        PeerError::LiveTerminal(code) => (code.code(), Some(410)),
        PeerError::LiveRetry(retry) => (retry.code(), Some(503)),
        PeerError::Unavailable => ("unavailable", None),
        PeerError::IdentityMismatch => ("identity_mismatch", None),
        PeerError::ProtocolUnsupported => ("protocol_unsupported", None),
        PeerError::Authentication => ("authentication", None),
        PeerError::InvalidResponse => ("invalid_response", None),
        PeerError::Rejected(status) => ("rejected", Some(status.as_u16())),
        PeerError::SourceFailed { status, code, .. } => (code, Some(status.as_u16())),
        PeerError::Busy { .. } => ("busy", Some(429)),
        PeerError::DolbyVisionUnsupported => ("dolby_vision_unsupported", None),
        PeerError::SourceRefused { code, .. } => (code, Some(422)),
        PeerError::StartNotYet { .. } => ("start_not_yet", Some(503)),
        PeerError::StartNotPrepared { .. } => ("source_not_prepared", Some(503)),
    };
    tracing::warn!(target: "plurx::sharing", operation, stage, error_class, http_status, source_stage, "receiver Source exchange refused");
}

#[derive(Default)]
pub(crate) struct ReceiverStartRegistry {
    channels: SourceChannels,
    ingress: ingress_custody::ReceiverIngressCache,
    entries: Mutex<Vec<Arc<ReceiverStartInner>>>,
    settled: Mutex<Vec<SettledReceiverAttempt>>,
    /// Registration order. A published Start supersedes only attempts that
    /// registered before it, so an older Start that publishes late can never
    /// retire the newer session that replaced it.
    registered: std::sync::atomic::AtomicU64,
}
/// An actual retained B owner for a processed Source successor. The session
/// correlation is one-way; it is never the playback bearer capability.
#[derive(Clone)]
pub(crate) struct ReceiverProcessedActivity {
    pub stop_id: String,
    pub source_server_id: uuid::Uuid,
    pub import_id: uuid::Uuid,
    pub catalogue_epoch: uuid::Uuid,
    pub item_id: String,
    pub viewer_id: i64,
}
struct SettledReceiverAttempt {
    user_id: i64,
    request_id: String,
    login_hash: String,
    fingerprint: String,
    end_confirmation: Option<Arc<retirement::ReceiverEndConfirmation>>,
    /// The retired B session, and the exact acknowledgement answers it gave:
    /// a commit retires the session it was sent to, so a client whose commit
    /// answer was lost replays it against this tombstone.
    session_id: Option<Uuid>,
    acknowledgement_replies: successor::AckReplies,
}
struct ReceiverStartInner {
    channels: Mutex<Vec<Arc<SourceChannel>>>,
    requests: join::Requests,
    intent: ReceiverSessionIntent,
    /// The viewer's own playback id from the retained request. B's Store and
    /// Source sessions use a per-session playback identity
    /// (`receiver_playback_id`); this groups one player's sessions.
    playback_id: String,
    /// Position in registration order (`ReceiverStartRegistry::registered`).
    ordinal: u64,
    /// The retained recipe asks for direct play: no HLS relay, status or
    /// control; only the `{file_base}/direct` byte relay.
    direct: bool,
    peer_session: crate::sharing_client::SourcePeerSession,
    request_id: String,
    fingerprint: String,
    state: Mutex<ReceiverStartState>,
    // Serialize actual owner observations with the SQL lease commit and its
    // retained-owner writeback. SQL remains the exact authority fence.
    lease_observation: tokio::sync::Mutex<()>,
    contact: Contact,
    persistence: std::sync::atomic::AtomicBool,
    start_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    stop: tokio_util::sync::CancellationToken,
    bodies: Arc<retirement::ReceiverBodyRegistry>,
    retirement_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    changed: tokio::sync::Notify,
    /// The viewer's start clock from the Start that created this attempt, or
    /// unset for a client that sent none: it then keeps today's fixed bounds.
    clock: std::sync::OnceLock<crate::media_pool::CreateStartupBudget>,
    /// When the viewer's retries can no longer rejoin this attempt: its
    /// whole remaining start plus one re-post's grace (the local create's
    /// owner window), fixed once with the clock. Both the re-post loop and
    /// the abandonment decision read this one instant.
    rejoin_window: std::sync::OnceLock<tokio::time::Instant>,
}
#[derive(Clone, Default)]
enum ReceiverClaimStage {
    #[default]
    NotAttempted,
    Claiming,
    NotAcquired,
    Acquired,
    Assigning(String),
    Assigned(String),
}
#[derive(Default)]
struct ReceiverStartState {
    claim: ReceiverClaimStage,
    /// The Start step its owner is at; it stays where a failure stopped it.
    step: ReceiverStartStep,
    start: Option<Result<ReceiverPublished, ReceiverStartError>>,
    // Never discarded on publication failure or loss of the original login.
    source: Option<ReceiverSourceAttachment>,
    received: Option<Arc<ReceivedSource>>,
    dispatched: Option<Arc<DispatchedSource>>,
    confirmed_source_end: Option<Arc<crate::sharing_client::SourceEndReceipt>>,
    dispatch_closed: bool,
    owner: Option<ReceiverSourceOwner>,
    planned_activation: Option<MediaSessionActivation>,
    retirement_started: bool,
    /// HTTP waiters awaiting readiness or admitting its accepted Start writer.
    waiters: usize,
    /// Readiness alone gives no viewer the session capability. Only actual
    /// accepted Start response admission transfers its lifetime to the viewer.
    start_response_claimed: bool,
    /// Reserved under the same mutex as response claim, before the ordinary
    /// retirement owner is started outside this lock.
    abandonment_claimed: bool,
    ingress_owner_identity: Option<String>,
    /// Why retirement began; read by the connection monitors when it stops.
    retirement_reason: Option<plurx_core::sharing_receiver_retirement::ReceiverRetirementReason>,
    /// Set by an outage ending: every transport is cut whatever the durable
    /// reason, so a partitioned node stops its bytes.
    retirement_cuts: bool,
    /// A renewal whose answer was lost: the store may hold this lease instead
    /// of the retained one. Readers try both and adopt the one the route
    /// carries; until then an empty read is unknown, not a revocation.
    pending_lease: Option<i64>,
    retired: bool,
    end_confirmation: Option<Arc<retirement::ReceiverEndConfirmation>>,
    /// Present on a session B started as a prepared successor.
    prepared: Option<successor::PreparedRole>,
    /// Directed-change bookkeeping and the one prepared successor slot.
    handoff: successor::HandoffState,
    /// The Source's latest typed "not yet", and how many it has given. A
    /// waiter is answered with one only if it arrived while that waiter was
    /// waiting, so a retry never takes a stale answer the owner has already
    /// re-posted past.
    source_retry: Option<(u64, crate::sharing_client::StartRetry)>,
}
// The only constructor joins the exact registry-owned Start task. This is
// neither Source settlement nor accepted B body/writer completion.
struct JoinedReceiverStart(Arc<ReceiverStartInner>);
impl ReceiverStartInner {
    /// Whether this session's retirement must cut every transport it was
    /// retained on. Only a hand-over to the same viewer's own successor
    /// (`Superseded`, or a withdrawn successor's `Replaced`) may leave an
    /// idle transport to finish what it is writing; revocation, deletion,
    /// an administrative stop, or a stop with no recorded reason cut.
    fn retirement_cuts_transports(&self) -> bool {
        use plurx_core::sharing_receiver_retirement::ReceiverRetirementReason as Reason;
        let owned = self.state.lock().expect("receiver owner");
        owned.retirement_cuts
            || !matches!(
                owned.retirement_reason,
                Some(Reason::Deleted | Reason::Superseded | Reason::Replaced)
            )
    }
    fn retain_dispatch(
        &self,
        dispatched: DispatchedSource,
    ) -> Result<(), crate::sharing_client::PeerError> {
        let mut owner = self.state.lock().expect("receiver owner");
        if owner.dispatch_closed || owner.dispatched.is_some() {
            return Err(crate::sharing_client::PeerError::Unavailable);
        }
        owner.dispatched = Some(Arc::new(dispatched));
        owner.step = ReceiverStartStep::SourceExchange;
        Ok(())
    }
    fn enter(&self, step: ReceiverStartStep) {
        self.state.lock().expect("receiver owner").step = step;
    }
}
struct DispatchedSource {
    credential: plurx_core::secrets::Secret,
    viewer_hash: String,
    endpoint: plurx_core::sharing::Endpoint,
}
/// Upstream capability sealed into the attached binding (Upstream purpose,
/// B-server/import AAD). It exists in cleartext only inside the capsule.
#[derive(serde::Serialize)]
struct UpstreamCapsuleOut<'a> {
    version: u8,
    reference: &'a plurx_core::sharing_catalogue::SharedReference,
    file_id: &'a plurx_core::sharing::SourceId,
    file_revision: &'a plurx_core::sharing_catalogue_details::FileRevision,
    source_request_id: Uuid,
    source_session_id: Uuid,
    source_incarnation_id: Uuid,
    source_owner_epoch: u64,
    viewer_hash: &'a str,
    endpoint: &'a plurx_core::sharing::Endpoint,
    credential: &'a str,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct UpstreamCapsule {
    version: u8,
    reference: plurx_core::sharing_catalogue::SharedReference,
    file_id: plurx_core::sharing::SourceId,
    file_revision: plurx_core::sharing_catalogue_details::FileRevision,
    #[serde(deserialize_with = "plurx_core::sharing::canonical_uuid")]
    source_request_id: Uuid,
    #[serde(deserialize_with = "plurx_core::sharing::canonical_uuid")]
    source_session_id: Uuid,
    #[serde(deserialize_with = "plurx_core::sharing::canonical_uuid")]
    source_incarnation_id: Uuid,
    source_owner_epoch: u64,
    viewer_hash: String,
    endpoint: plurx_core::sharing::Endpoint,
    #[serde(deserialize_with = "plurx_core::sharing::wire_secret")]
    credential: plurx_core::secrets::Secret,
}
/// Dispatch facts sealed before the first Start byte (same purpose and AAD
/// as the upstream capsule; the closed `kind` keeps the two apart).
#[derive(serde::Serialize)]
struct DispatchCapsuleOut<'a> {
    version: u8,
    kind: &'static str,
    reference: &'a plurx_core::sharing_catalogue::SharedReference,
    file_id: &'a plurx_core::sharing::SourceId,
    file_revision: &'a plurx_core::sharing_catalogue_details::FileRevision,
    source_request_id: Uuid,
    viewer_hash: &'a str,
    endpoint: &'a plurx_core::sharing::Endpoint,
    credential: &'a str,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DispatchCapsule {
    version: u8,
    kind: String,
    reference: plurx_core::sharing_catalogue::SharedReference,
    file_id: plurx_core::sharing::SourceId,
    file_revision: plurx_core::sharing_catalogue_details::FileRevision,
    #[serde(deserialize_with = "plurx_core::sharing::canonical_uuid")]
    source_request_id: Uuid,
    viewer_hash: String,
    endpoint: plurx_core::sharing::Endpoint,
    #[serde(deserialize_with = "plurx_core::sharing::wire_secret")]
    credential: plurx_core::secrets::Secret,
}
const DISPATCH_CAPSULE_KIND: &str = "receiver_dispatch";
/// Seal the facts a recovered owner needs to send the End this dispatch owes.
pub(crate) fn seal_dispatch_capsule(
    key: &plurx_core::secrets::CredentialKey,
    server: Uuid,
    intent: &ReceiverSessionIntent,
    credential: &plurx_core::secrets::Secret,
    viewer_hash: &str,
    endpoint: &plurx_core::sharing::Endpoint,
) -> Result<plurx_core::secrets::SealedSecret, ReceiverStartError> {
    let recipe = &intent.recipe;
    let capsule = plurx_core::secrets::Secret::from_cleartext(
        serde_json::to_string(&DispatchCapsuleOut {
            version: 1,
            kind: DISPATCH_CAPSULE_KIND,
            reference: &recipe.reference,
            file_id: &recipe.file_id,
            file_revision: &recipe.file_revision,
            source_request_id: recipe.source_request_id,
            viewer_hash,
            endpoint,
            credential: credential.expose(),
        })
        .map_err(|_| ReceiverStartError::Unresolved)?,
    );
    key.seal_sharing(
        SharingSecretPurpose::Upstream,
        server,
        intent.scope.import_id,
        capsule.expose(),
    )
    .map_err(|_| ReceiverStartError::Unresolved)
}
struct ReceivedSource {
    credential: plurx_core::secrets::Secret,
    viewer_hash: String,
    endpoint: plurx_core::sharing::Endpoint,
    incarnation: Uuid,
    receiver_presentation_affirmed: bool,
    start: ReceivedStart,
}
/// Compare authenticated current plaintext with an actual retained invocation.
/// Ciphertext equality is intentionally not part of the immutable Source tuple.
fn current_capsule_matches_received(
    intent: &ReceiverSessionIntent,
    binding: &ReceiverSourceBinding,
    capsule: &UpstreamCapsule,
    received: &ReceivedSource,
) -> Result<bool, ReceiverStartError> {
    let (session, epoch) = received.source_tuple()?;
    Ok(capsule.version == 1
        && capsule.reference == intent.recipe.reference
        && capsule.reference == binding.reference
        && capsule.file_id == intent.recipe.file_id
        && capsule.file_id == binding.file_id
        && capsule.file_revision == intent.recipe.file_revision
        && capsule.file_revision == binding.file_revision
        && capsule.source_request_id == intent.recipe.source_request_id
        && capsule.source_request_id == binding.source_request_id
        && capsule.source_session_id == binding.source_session_id
        && capsule.source_session_id == session
        && capsule.source_incarnation_id == binding.source_incarnation_id
        && capsule.source_incarnation_id == received.incarnation
        && capsule.source_owner_epoch == epoch
        && capsule.viewer_hash == received.viewer_hash
        && capsule.endpoint == received.endpoint
        && capsule.credential.expose() == received.credential.expose())
}
/// The Source Start B received, of the presentation its recipe names.
enum ReceivedStart {
    Hls(Box<StartResponse>),
    Direct(crate::http::sharing_direct_wire::SourceDirectStart),
}
impl ReceivedSource {
    fn hls(&self) -> Option<&StartResponse> {
        match &self.start {
            ReceivedStart::Hls(response) => Some(response.as_ref()),
            ReceivedStart::Direct(_) => None,
        }
    }
    fn direct(&self) -> Option<&crate::http::sharing_direct_wire::SourceDirectStart> {
        match &self.start {
            ReceivedStart::Direct(direct) => Some(direct),
            ReceivedStart::Hls(_) => None,
        }
    }
    fn lineage(
        &self,
    ) -> Result<crate::sharing_client::SourcePeerLineage, crate::sharing_client::PeerError> {
        match &self.start {
            ReceivedStart::Hls(response) => {
                crate::sharing_client::SourcePeerLineage::from_start(self.incarnation, response)
            }
            ReceivedStart::Direct(direct) => {
                crate::sharing_client::SourcePeerLineage::from_direct(self.incarnation, direct)
            }
        }
    }
    /// The received Source session UUID and owner epoch.
    fn source_tuple(&self) -> Result<(Uuid, u64), ReceiverStartError> {
        let (session, epoch) = match &self.start {
            ReceivedStart::Hls(response) => (
                response.session_id.as_str(),
                response
                    .control
                    .as_ref()
                    .ok_or(ReceiverStartReason::SourceAnswerInvalid)?
                    .control_epoch,
            ),
            ReceivedStart::Direct(direct) => (
                direct.session_id.as_str(),
                u64::try_from(direct.control_epoch)
                    .map_err(|_| ReceiverStartReason::SourceAnswerInvalid)?,
            ),
        };
        Ok((
            Uuid::parse_str(session).map_err(|_| ReceiverStartReason::SourceAnswerInvalid)?,
            epoch,
        ))
    }
}
/// What B published to its viewer: the ordinary Start or the direct reply.
#[derive(Clone, serde::Serialize)]
#[serde(untagged)]
pub(crate) enum ReceiverPublished {
    Hls(Box<StartResponse>),
    Direct(crate::http::sharing_direct_wire::SharedDirectStart),
}
#[derive(Clone)]
pub(crate) struct ReceiverStartActor(Arc<ReceiverStartInner>);
impl ReceiverStartRegistry {
    pub(crate) fn processed_activities(&self) -> Vec<ReceiverProcessedActivity> {
        self.entries
            .lock()
            .expect("receiver registry")
            .iter()
            .filter_map(|entry| {
                let processed =
                    serde_json::from_str::<serde_json::Value>(&entry.intent.recipe.request_json)
                        .ok()
                        .and_then(|request| {
                            request.get("processed_upgrade").and_then(|v| v.as_bool())
                        })
                        == Some(true);
                if !processed {
                    return None;
                }
                let owned = entry.state.lock().expect("receiver owner");
                let owner = owned.owner.as_ref()?;
                if owned.prepared.is_none() || owned.retirement_started || owned.retired {
                    return None;
                }
                Some(ReceiverProcessedActivity {
                    stop_id: format!(
                        "receiver-{}",
                        crate::transcode::session_log_id(&owner.session_id.to_string())
                    ),
                    source_server_id: entry.intent.scope.source_server_id,
                    import_id: entry.intent.scope.import_id,
                    catalogue_epoch: entry.intent.scope.catalogue_epoch,
                    item_id: entry.intent.recipe.reference.item_id.as_str().to_owned(),
                    viewer_id: entry.intent.user_id,
                })
            })
            .take(64)
            .collect()
    }

    /// Retire only the exact retained B successor; its ordinary incumbent is
    /// not selected. The existing retirement owner must confirm Source End.
    pub(crate) async fn stop_processed_activity(
        &self,
        state: Arc<AppState>,
        id: &str,
    ) -> Result<bool, ()> {
        let entry = self
            .entries
            .lock()
            .expect("receiver registry")
            .iter()
            .find(|entry| {
                let owned = entry.state.lock().expect("receiver owner");
                let Some(owner) = owned.owner.as_ref() else {
                    return false;
                };
                owned.prepared.is_some()
                    && !owned.retired
                    && format!(
                        "receiver-{}",
                        crate::transcode::session_log_id(&owner.session_id.to_string())
                    ) == id
                    && serde_json::from_str::<serde_json::Value>(&entry.intent.recipe.request_json)
                        .ok()
                        .and_then(|request| {
                            request.get("processed_upgrade").and_then(|v| v.as_bool())
                        })
                        == Some(true)
            })
            .cloned();
        let Some(entry) = entry else {
            return Ok(false);
        };
        let session = entry
            .state
            .lock()
            .expect("receiver owner")
            .owner
            .as_ref()
            .ok_or(())?
            .session_id;
        let actor = ReceiverStartActor(entry);
        actor.begin_retirement(
            state,
            plurx_core::sharing_receiver_retirement::ReceiverRetirementReason::Deleted,
        );
        actor.wait_confirmed_end(session).await.map_err(|_| ())?;
        Ok(true)
    }
    fn confirmed_end(&self, session: Uuid) -> bool {
        // Retirement publishes the actual receipt on its retained entry. The
        // settled cache is populated only when a later Start prunes entries;
        // exact End retries must not depend on an unrelated Start arriving.
        let retained = self
            .entries
            .lock()
            .expect("receiver registry")
            .iter()
            .any(|entry| {
                entry
                    .state
                    .lock()
                    .expect("receiver owner")
                    .end_confirmation
                    .as_ref()
                    .is_some_and(|proof| proof.session_id() == session)
            });
        retained
            || self
                .settled
                .lock()
                .expect("settled receiver attempts")
                .iter()
                .any(|attempt| {
                    attempt
                        .end_confirmation
                        .as_ref()
                        .is_some_and(|proof| proof.session_id() == session)
                })
    }
    /// A live (not yet retired) local actor owns this Source request. Crash
    /// recovery never claims such a route: that actor is its owner.
    fn holds(&self, incarnation: Uuid) -> bool {
        self.entries
            .lock()
            .expect("receiver registry")
            .iter()
            .any(|entry| {
                entry.intent.recipe.source_request_id == incarnation
                    && !entry.state.lock().expect("receiver owner").retired
            })
    }
    /// The exact answer a retired, pruned B session gave this acknowledgement
    /// exchange, if it retained one. Read-only: it never names an owner.
    fn settled_acknowledgement_replay(
        &self,
        session: Uuid,
        request: &crate::playback_control::ControlRequestV1,
    ) -> Option<successor::AckReplay> {
        self.settled
            .lock()
            .expect("settled receiver attempts")
            .iter()
            .filter(|attempt| attempt.session_id == Some(session))
            .find_map(|attempt| attempt.acknowledgement_replies.replay(request))
    }
    fn settled_acknowledgement_replies(&self, session: Uuid) -> bool {
        self.settled
            .lock()
            .expect("settled receiver attempts")
            .iter()
            .any(|attempt| {
                attempt.session_id == Some(session) && !attempt.acknowledgement_replies.is_empty()
            })
    }
    pub(crate) fn by_session(&self, session: Uuid) -> Option<ReceiverStartActor> {
        self.entries
            .lock()
            .expect("receiver registry")
            .iter()
            .find_map(|entry| {
                let owned = entry.state.lock().expect("receiver owner");
                owned
                    .owner
                    .as_ref()
                    .filter(|owner| owner.session_id == session)
                    .map(|_| ReceiverStartActor(entry.clone()))
            })
    }
    /// Make-before-break for one player's reopen. Called by an owner only
    /// after its own Start is published: every older live attempt of the same
    /// viewer and player playback id is handed to its single retirement owner,
    /// which sends the Source its End and frees both slots. Nothing here
    /// deletes a row, abandons an obligation or waits on a timer; an attempt
    /// that is not yet published supersedes nothing, so a successor that never
    /// publishes leaves its predecessor serving.
    fn supersede_predecessors(
        &self,
        state: &Arc<AppState>,
        published: &Arc<ReceiverStartInner>,
    ) -> usize {
        let predecessors = self.superseded_by(published);
        for predecessor in &predecessors {
            predecessor.begin_retirement(
                state.clone(),
                plurx_core::sharing_receiver_retirement::ReceiverRetirementReason::Superseded,
            );
        }
        predecessors.len()
    }
    /// The older live attempts of the same viewer and player playback id that
    /// a published, live `published` replaces.
    fn superseded_by(&self, published: &Arc<ReceiverStartInner>) -> Vec<ReceiverStartActor> {
        {
            let owned = published.state.lock().expect("receiver owner");
            if !matches!(owned.start, Some(Ok(_))) || owned.retirement_started {
                return Vec::new();
            }
        }
        self.entries
            .lock()
            .expect("receiver registry")
            .iter()
            .filter(|entry| {
                !Arc::ptr_eq(entry, published)
                    && entry.intent.user_id == published.intent.user_id
                    && entry.playback_id == published.playback_id
                    && entry.ordinal < published.ordinal
                    && !entry
                        .state
                        .lock()
                        .expect("receiver owner")
                        .retirement_started
            })
            .map(|entry| ReceiverStartActor(entry.clone()))
            .collect()
    }
    pub(crate) fn begin(
        &self,
        state: Arc<AppState>,
        intent: ReceiverSessionIntent,
        request_id: String,
        playback_id: String,
        source_wrapper: String,
        clock: Option<crate::media_pool::CreateStartupBudget>,
    ) -> Result<ReceiverStartActor, ReceiverStartError> {
        let (entry, created) = self.register(intent, request_id, &playback_id, &source_wrapper)?;
        if !created {
            return Ok(ReceiverStartActor(entry));
        }
        // Before the owner exists, so its first Source send already has it.
        if let Some(clock) = clock {
            let _ = entry.rejoin_window.set(clock.owner_window(
                tokio::time::Instant::now() + Duration::from_secs(305),
                crate::http::hls::OWNED_CREATE_REPOST_GRACE,
            ));
            let _ = entry.clock.set(clock);
        }
        Ok(self.spawn_owner(state, entry, source_wrapper))
    }
    /// Spawn the one owner task of a just-registered attempt.
    fn spawn_owner(
        &self,
        state: Arc<AppState>,
        entry: Arc<ReceiverStartInner>,
        source_wrapper: String,
    ) -> ReceiverStartActor {
        // The owner is inserted before the first claim, activation or Source send.
        // Dropping an HTTP waiter never drops the owned producer obligation.
        let owner = entry.clone();
        let (installed, ready) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            // Cleanup cannot race the installation of the exact task it joins.
            if ready.await.is_err() {
                return;
            }
            let result = run_owner(state.clone(), owner.clone(), source_wrapper).await;
            if let Err(error) = result {
                // An owner whose authority stayed unknown, or whose Source stayed
                // unreachable until its lease could not be renewed, ended in an
                // outage, not a revocation.
                let published = matches!(
                    owner.state.lock().expect("receiver owner").start,
                    Some(Ok(_))
                );
                let outage = published
                    && matches!(
                        error,
                        ReceiverStartError::Unknown | ReceiverStartError::PeerUnavailable
                    );
                // An uncommitted prepared successor that failed or reached its
                // deadline is withdrawn, as a Local aborted successor is.
                let reason = if owner.awaiting_commit() {
                    plurx_core::sharing_receiver_retirement::ReceiverRetirementReason::Replaced
                } else {
                    plurx_core::sharing_receiver_retirement::ReceiverRetirementReason::Revoked
                };
                // The one place a Start's failure is kept, so the one place it
                // is named: which step stopped, and why. A published session
                // ending (a normal End among them) is not a Start's failure.
                let error = if published {
                    error
                } else {
                    error.as_start_result()
                };
                let step = {
                    let mut owned = owner.state.lock().expect("receiver owner");
                    owned.start = Some(Err(error));
                    owned.step
                };
                if !published {
                    log_start_refusal("owner", step, error);
                }
                owner.changed.notify_waiters();
                if outage && !owner.awaiting_commit() {
                    ReceiverStartActor(owner).begin_outage_retirement(state);
                } else {
                    ReceiverStartActor(owner).begin_retirement(state, reason);
                }
            }
        });
        *entry.start_task.lock().expect("receiver start task") = Some(task);
        let _ = installed.send(());
        ReceiverStartActor(entry)
    }
    fn register(
        &self,
        intent: ReceiverSessionIntent,
        request_id: String,
        playback_id: &str,
        source_wrapper: &str,
    ) -> Result<(Arc<ReceiverStartInner>, bool), ReceiverStartError> {
        if !crate::sharing::receiver_initial_request_supported(&intent.recipe.request_json) {
            return Err(ReceiverStartError::Unsupported);
        }
        let reference = crate::sharing::receiver_source_request(&intent, source_wrapper)
            .map_err(|_| ReceiverStartError::Conflict)?;
        let peer_session =
            crate::sharing_client::SourcePeerSession::new(reference, source_wrapper.as_bytes())
                .map_err(|_| ReceiverStartError::Conflict)?;
        let original: serde_json::Value = serde_json::from_str(&intent.recipe.request_json)
            .map_err(|_| ReceiverStartError::Conflict)?;
        if original
            .get("playback_id")
            .and_then(serde_json::Value::as_str)
            != Some(playback_id)
            || original
                .get("request_id")
                .and_then(serde_json::Value::as_str)
                != Some(&request_id)
        {
            return Err(ReceiverStartError::Conflict);
        }
        if request_id.is_empty()
            || request_id.len() > 128
            || request_id.chars().any(char::is_control)
            || playback_id.is_empty()
            || playback_id.len() > 128
            || intent.source_position_ms != 0
        {
            return Err(ReceiverStartError::Conflict);
        }
        let fingerprint = intent
            .recipe
            .request_fingerprint()
            .map_err(|_| ReceiverStartError::Conflict)?;
        let mut entries = self.entries.lock().expect("receiver starts");
        // Only the detached retirement owner marks an entry retired: after
        // actual joins and Applied/Replay, or when it ends without them. Keep
        // bounded non-authorizing tombstones so exact retries cannot recreate
        // an already ended actor; only a confirmed one carries an End receipt.
        let mut settled = self.settled.lock().expect("settled receiver attempts");
        entries.retain(|entry| {
            let mut owned = entry.state.lock().expect("receiver owner");
            if !owned.retired {
                return true;
            }
            if settled.len() == 64 {
                settled.remove(0);
            }
            settled.push(SettledReceiverAttempt {
                user_id: entry.intent.user_id,
                request_id: entry.request_id.clone(),
                login_hash: entry.intent.login_hash.clone(),
                fingerprint: entry.fingerprint.clone(),
                end_confirmation: owned.end_confirmation.clone(),
                session_id: owned.owner.as_ref().map(|owner| owner.session_id),
                acknowledgement_replies: std::mem::take(&mut owned.handoff.replies),
            });
            false
        });
        if let Some(previous) = settled
            .iter()
            .find(|s| s.user_id == intent.user_id && s.request_id == request_id)
        {
            return Err(
                if previous.fingerprint == fingerprint && previous.login_hash == intent.login_hash {
                    ReceiverStartReason::RequestSettled.into()
                } else {
                    ReceiverStartError::Conflict
                },
            );
        }
        drop(settled);
        if let Some(entry) = entries
            .iter()
            .find(|entry| entry.intent.user_id == intent.user_id && entry.request_id == request_id)
        {
            if entry.fingerprint != fingerprint || entry.intent.login_hash != intent.login_hash {
                return Err(ReceiverStartError::Conflict);
            }
            return Ok((entry.clone(), false));
        }
        // B knows the original player identity as well as the file.
        // Unrelated tabs and titles need their own slots.
        let incoming = (
            intent.scope.import_id,
            intent.user_id,
            intent.recipe.file_id.as_str(),
            playback_id,
        );
        let mut viewers = std::collections::HashMap::new();
        for entry in entries.iter() {
            let key = (
                entry.intent.scope.import_id,
                entry.intent.user_id,
                entry.intent.recipe.file_id.as_str(),
                entry.playback_id.as_str(),
            );
            *viewers.entry(key).or_insert(0) += 1;
        }
        if viewers.get(&incoming).is_some_and(|owners| *owners >= 2)
            || (viewers.len() >= 8 && !viewers.contains_key(&incoming))
        {
            return Err(ReceiverStartError::Capacity);
        }
        let direct = peer_session.is_direct();
        let entry = Arc::new(ReceiverStartInner {
            channels: Default::default(),
            requests: Default::default(),
            intent,
            playback_id: playback_id.to_owned(),
            ordinal: self
                .registered
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            direct,
            peer_session,
            request_id,
            fingerprint,
            state: Mutex::new(ReceiverStartState::default()),
            lease_observation: tokio::sync::Mutex::new(()),
            contact: Contact::default(),
            persistence: std::sync::atomic::AtomicBool::new(false),
            start_task: Mutex::new(None),
            stop: tokio_util::sync::CancellationToken::new(),
            bodies: Arc::new(retirement::ReceiverBodyRegistry::default()),
            retirement_task: Mutex::new(None),
            changed: tokio::sync::Notify::new(),
            clock: std::sync::OnceLock::new(),
            rejoin_window: std::sync::OnceLock::new(),
        });
        entries.push(entry.clone());
        Ok((entry, true))
    }
}
/// Whether a receiver session's recipe names exactly this signed file: import,
/// lifecycle, Source item, file and revision. A session for another file, or
/// for an earlier revision or lifecycle of this one, binds nothing here.
pub(crate) fn recipe_binds_file(
    intent: &ReceiverSessionIntent,
    reference: &plurx_core::sharing_file_locators::FileLocatorReference,
) -> bool {
    let recipe = &intent.recipe;
    intent.scope.import_id == reference.item.import_id
        && recipe.reference == reference.item
        && recipe.lifecycle_generation == reference.lifecycle_generation
        && recipe.file_id == reference.file_id
        && recipe.file_revision == reference.revision
}
impl ReceiverStartActor {
    // The feature belongs to this verified connection. During a failed dial
    // there is no new handshake, so use the session's last verified negotiation.
    fn observe_peer(&self, peer: &mut crate::sharing_client::PeerConnection) -> bool {
        peer.observe_answers(&self.0.contact);
        let negotiated = peer.answer_persistence();
        self.0
            .persistence
            .store(negotiated, std::sync::atomic::Ordering::Relaxed);
        negotiated
    }

    // Record authenticated terminal evidence on the exact owner before
    // another await. Dropping a waiter cannot retract it. No content or
    // delivery proof is released here.
    fn observe_terminal(
        &self,
        state: &AppState,
        error: &crate::sharing_client::PeerError,
    ) -> Result<(), ReceiverStartError> {
        if let crate::sharing_client::PeerError::LiveTerminal(code) = error {
            self.begin_retirement(
                Arc::new(state.clone()),
                plurx_core::sharing_receiver_retirement::ReceiverRetirementReason::Revoked,
            );
            return Err(ReceiverStartError::LiveTerminal(*code));
        }
        Ok(())
    }

    fn source_ended(&self, state: Arc<AppState>) -> axum::response::Response {
        use axum::response::IntoResponse;
        self.begin_retirement(
            state,
            plurx_core::sharing_receiver_retirement::ReceiverRetirementReason::Revoked,
        );
        super::error::ApiError::typed(
            axum::http::StatusCode::GONE,
            "session_ended",
            "Shared playback ended",
        )
        .into_response()
    }

    fn dial_failure(&self, error: crate::sharing_client::PeerError) -> ReceiverStartError {
        if self
            .0
            .persistence
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            ReceiverStartError::PeerUnavailable
        } else {
            peer_failure(error)
        }
    }

    /// A file asset requested under `session=` is bound when this live
    /// session plays exactly that file and its delivery attachment (original
    /// login and delivery grant) is still current. Answers the session's
    /// viewer and original login; it creates and changes nothing.
    pub(crate) async fn bound_file_viewer(
        &self,
        state: &AppState,
        reference: &plurx_core::sharing_file_locators::FileLocatorReference,
    ) -> Result<(i64, String), ReceiverStartError> {
        if !recipe_binds_file(&self.0.intent, reference) {
            return Err(ReceiverStartError::Conflict);
        }
        self.current_delivery_attachment(state).await?;
        Ok((self.0.intent.user_id, self.0.intent.login_hash.clone()))
    }
    /// The wall-clock millisecond at which the connection monitor must look
    /// without a change (A6 M3): the owner's current lease or the original
    /// login's expiry, whichever is first. Read from the owner's state at
    /// each wait, so a renewal moves it. `None` without a retained Source.
    /// The delivery grant needs no term of its own: its deadline is at most
    /// the lease and the login, and is renewed with the lease.
    fn delivery_deadline_ms(&self, login_expires_at_ms: Option<i64>) -> Option<i64> {
        let lease = self
            .0
            .state
            .lock()
            .expect("receiver owner")
            .source
            .as_ref()
            .map(|retained| retained.owner.lease_expires_at_ms)?;
        Some(login_expires_at_ms.map_or(lease, |login| login.min(lease)))
    }
    async fn current_delivery_attachment(
        &self,
        state: &AppState,
    ) -> Result<
        (
            plurx_core::sharing_receiver_sessions::ReceiverSessionWriteAuthority,
            ReceiverSourceAttachment,
            Arc<ReceivedSource>,
        ),
        ReceiverStartError,
    > {
        let _lease_observation = self.0.lease_observation.lock().await;
        self.current_delivery_attachment_locked(state).await
    }
    async fn current_delivery_attachment_locked(
        &self,
        state: &AppState,
    ) -> Result<
        (
            plurx_core::sharing_receiver_sessions::ReceiverSessionWriteAuthority,
            ReceiverSourceAttachment,
            Arc<ReceivedSource>,
        ),
        ReceiverStartError,
    > {
        if self.0.stop.is_cancelled() {
            return Err(ReceiverStartError::Ending);
        }
        let (mut attachment, received, pending) = {
            let owned = self.0.state.lock().expect("receiver owner");
            if !matches!(owned.start, Some(Ok(_))) || owned.retirement_started {
                return Err(ReceiverStartError::Ending);
            }
            let mut attachment = owned.source.clone().ok_or(ReceiverStartError::Ending)?;
            attachment.owner = owned.owner.clone().ok_or(ReceiverStartError::Ending)?;
            (
                attachment,
                owned.received.clone().ok_or(ReceiverStartError::Ending)?,
                owned.pending_lease,
            )
        };
        attachment.owner.now_ms = clock_ms();
        let authority = state
            .store
            .prepare_receiver_session_authority(self.0.intent.clone())
            .await
            .map_err(|_| ReceiverStartError::Unknown)?
            .ok_or(ReceiverStartReason::AuthorityAbsent)?;
        let mut snapshot = state
            .store
            .receiver_source_binding(&authority, &attachment.owner)
            .await
            .map_err(|_| ReceiverStartError::Unknown)?;
        // A renewal whose answer was lost may have committed: the route then
        // carries the pending lease, which this exact owner adopts.
        let mut adopted = None;
        if let Some(lease) = pending.filter(|_| snapshot.is_none()) {
            let mut committed = attachment.owner.clone();
            committed.lease_expires_at_ms = lease;
            snapshot = state
                .store
                .receiver_source_binding(&authority, &committed)
                .await
                .map_err(|_| ReceiverStartError::Unknown)?;
            if snapshot.is_some() {
                attachment.owner = committed;
                adopted = Some(lease);
            }
        }
        let snapshot = snapshot.ok_or_else(|| absence_given(&attachment.owner, pending))?;
        let a = &attachment.binding;
        let b = &snapshot.binding;
        if snapshot.response_json.is_none()
            || a.reference != b.reference
            || a.file_id != b.file_id
            || a.file_revision != b.file_revision
            || a.source_request_id != b.source_request_id
            || a.source_session_id != b.source_session_id
            || a.source_incarnation_id != b.source_incarnation_id
        {
            return Err(ReceiverStartReason::BindingMismatch.into());
        }
        let local = state
            .store
            .sharing_identity(clock_ms())
            .await
            .map_err(|_| ReceiverStartError::Unknown)?;
        // Rewrap changes ciphertext, never the retained actual Source. Open only
        // the current envelope, then pin that exact ciphertext in subsequent CAS.
        let opened = state
            .sharing
            .key
            .open_sharing(
                SharingSecretPurpose::Upstream,
                local.server_id,
                self.0.intent.scope.import_id,
                &b.capability_envelope,
            )
            .map_err(|_| ReceiverStartError::Unknown)?;
        let capsule: UpstreamCapsule = serde_json::from_str(opened.expose())
            .map_err(|_| ReceiverStartReason::RecordInvalid)?;
        if !current_capsule_matches_received(&self.0.intent, b, &capsule, &received)? {
            return Err(ReceiverStartReason::BindingMismatch.into());
        }
        attachment.binding = b.clone();
        let hash = plurx_core::auth::hash_token(&attachment.owner.session_id.to_string());
        state
            .store
            .receiver_delivery(&authority, &attachment, &hash)
            .await
            .map_err(|_| ReceiverStartError::Unknown)?
            .ok_or_else(|| {
                absence_given(&attachment.owner, pending.filter(|_| adopted.is_none()))
            })?;
        if self.0.stop.is_cancelled() {
            return Err(ReceiverStartError::Ending);
        }
        {
            let mut owned = self.0.state.lock().expect("receiver owner");
            if owned.retirement_started
                || !owned
                    .received
                    .as_ref()
                    .is_some_and(|actual| Arc::ptr_eq(actual, &received))
            {
                return Err(ReceiverStartError::Ending);
            }
            let retained = owned.source.as_mut().ok_or(ReceiverStartError::Ending)?;
            if retained.owner.incarnation_id != attachment.owner.incarnation_id
                || retained.owner.session_id != attachment.owner.session_id
                || retained.owner.owner_node_id != attachment.owner.owner_node_id
                || retained.owner.owner_epoch != attachment.owner.owner_epoch
            {
                return Err(ReceiverStartReason::BindingMismatch.into());
            }
            retained.binding = attachment.binding.clone();
            if let Some(lease) = adopted {
                retained.owner.lease_expires_at_ms = lease;
                if let Some(owner) = owned.owner.as_mut() {
                    owner.lease_expires_at_ms = lease;
                }
                owned.pending_lease = None;
            }
        }
        Ok((authority, attachment, received))
    }
    // Cleanup-only refresh after actual start ownership joins. Metadata cannot
    // manufacture a received Source or dispatch; current plaintext must equal
    // this exact retained owner, including when the original grant is revoked.
    async fn refresh_cleanup_capsules(
        &self,
        state: &AppState,
        joined: &JoinedReceiverStart,
        route: &plurx_core::domain::MediaSessionRoute,
    ) -> Result<Option<ReceiverSourceBinding>, ReceiverStartError> {
        if !Arc::ptr_eq(&self.0, &joined.0) {
            return Err(ReceiverStartError::Unresolved);
        }
        let (owner, attachment, received, dispatched) = {
            let held = self.0.state.lock().expect("receiver owner");
            if !held.dispatch_closed {
                return Err(ReceiverStartError::Unresolved);
            }
            (
                held.owner.clone().ok_or(ReceiverStartError::Unresolved)?,
                held.source.clone(),
                held.received.clone(),
                held.dispatched.clone(),
            )
        };
        let current = state
            .store
            .receiver_cleanup_capsules(
                route,
                &owner,
                attachment.as_ref().map(|a| &a.binding),
                &self.0.intent,
            )
            .await
            .map_err(|_| ReceiverStartError::Unresolved)?
            .ok_or(ReceiverStartError::Unresolved)?;
        let local = state
            .store
            .sharing_identity(clock_ms())
            .await
            .map_err(|_| ReceiverStartError::Unresolved)?;
        match (&current.binding, &received) {
            (Some(binding), Some(received)) => {
                let opened = state
                    .sharing
                    .key
                    .open_sharing(
                        SharingSecretPurpose::Upstream,
                        local.server_id,
                        self.0.intent.scope.import_id,
                        &binding.capability_envelope,
                    )
                    .map_err(|_| ReceiverStartError::Unresolved)?;
                let capsule: UpstreamCapsule = serde_json::from_str(opened.expose())
                    .map_err(|_| ReceiverStartError::Unresolved)?;
                if !current_capsule_matches_received(&self.0.intent, binding, &capsule, received)? {
                    return Err(ReceiverStartError::Unresolved);
                }
            }
            (None, None) => {}
            _ => return Err(ReceiverStartError::Unresolved),
        }
        match (&current.dispatch, &dispatched) {
            (Some(envelope), Some(dispatched)) => {
                let opened = state
                    .sharing
                    .key
                    .open_sharing(
                        SharingSecretPurpose::Upstream,
                        local.server_id,
                        self.0.intent.scope.import_id,
                        envelope,
                    )
                    .map_err(|_| ReceiverStartError::Unresolved)?;
                let capsule: DispatchCapsule = serde_json::from_str(opened.expose())
                    .map_err(|_| ReceiverStartError::Unresolved)?;
                let recipe = &self.0.intent.recipe;
                if capsule.version != 1
                    || capsule.kind != DISPATCH_CAPSULE_KIND
                    || capsule.reference != recipe.reference
                    || capsule.file_id != recipe.file_id
                    || capsule.file_revision != recipe.file_revision
                    || capsule.source_request_id != recipe.source_request_id
                    || capsule.viewer_hash != dispatched.viewer_hash
                    || capsule.endpoint != dispatched.endpoint
                    || capsule.credential.expose() != dispatched.credential.expose()
                    || received.as_ref().is_some_and(|source| {
                        capsule.viewer_hash != source.viewer_hash
                            || capsule.endpoint != source.endpoint
                            || capsule.credential.expose() != source.credential.expose()
                    })
                {
                    return Err(ReceiverStartError::Unresolved);
                }
            }
            (None, None) => {}
            _ => return Err(ReceiverStartError::Unresolved),
        }
        let mut held = self.0.state.lock().expect("receiver owner");
        let same_received = match (&held.received, &received) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        let same_dispatched = match (&held.dispatched, &dispatched) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !held.dispatch_closed
            || !same_received
            || !same_dispatched
            || !held.owner.as_ref().is_some_and(|actual| {
                actual.incarnation_id == owner.incarnation_id
                    && actual.session_id == owner.session_id
                    && actual.owner_node_id == owner.owner_node_id
                    && actual.owner_epoch == owner.owner_epoch
            })
        {
            return Err(ReceiverStartError::Unresolved);
        }
        match (&mut held.source, &current.binding) {
            (Some(attachment), Some(binding)) => attachment.binding = binding.clone(),
            (None, None) => {}
            _ => return Err(ReceiverStartError::Unresolved),
        }
        Ok(current.binding)
    }
    pub(crate) async fn record_progress(
        &self,
        state: &AppState,
        user_id: i64,
        login_hash: &str,
        import: Uuid,
        item: &plurx_core::sharing::SourceId,
        beat: &ReceiverProgressBeat,
    ) -> Result<
        (
            plurx_core::sharing_receiver_progress::ReceiverProgressOutcome,
            Option<i64>,
        ),
        ReceiverStartError,
    > {
        // A prepared successor is not what the viewer watches until the
        // client commits to it: beats keep naming the predecessor until then.
        if self.0.intent.user_id != user_id
            || self.0.intent.login_hash != login_hash
            || self.0.intent.recipe.reference.import_id != import
            || &self.0.intent.recipe.reference.item_id != item
            || self.0.awaiting_commit()
        {
            return Err(ReceiverStartError::Unavailable);
        }
        let failed = |step: &'static str| {
            move |error: &ReceiverStartError| {
                tracing::warn!(target: "plurx::sharing", step, ?error, "shared progress beat not saved");
            }
        };
        let (_, attachment, _) = self
            .current_delivery_attachment(state)
            .await
            .inspect_err(failed("attachment"))?;
        if attachment.owner.session_id.to_string() != beat.session_id {
            return Err(ReceiverStartError::Unavailable).inspect_err(failed("session"));
        }
        self.current_source_status(state)
            .await
            .inspect_err(failed("source_status"))?;
        self.save_progress_under_current_lease(state, user_id, beat)
            .await
            .inspect_err(failed("save"))
    }
    /// The write names the exact lease it was proved under, and the owner
    /// renews that lease every ten seconds. The Source exchange before this
    /// takes long enough for a renewal to commit, so the lease is read here,
    /// after it, and held still until the write is answered.
    async fn save_progress_under_current_lease(
        &self,
        state: &AppState,
        user_id: i64,
        beat: &ReceiverProgressBeat,
    ) -> Result<
        (
            plurx_core::sharing_receiver_progress::ReceiverProgressOutcome,
            Option<i64>,
        ),
        ReceiverStartError,
    > {
        use plurx_core::sharing_receiver_progress::{ReceiverProgress, ReceiverProgressOutcome};
        let _lease_observation = self.0.lease_observation.lock().await;
        let (authority, attachment, _) = self.current_delivery_attachment_locked(state).await?;
        if attachment.owner.session_id.to_string() != beat.session_id {
            return Err(ReceiverStartError::Unavailable);
        }
        let progress = ReceiverProgress {
            attachment,
            sequence: beat.sequence,
            position_ms: beat.position_ms,
            duration_ms: beat.duration_ms,
            watched: beat.watched,
        };
        let outcome = state
            .store
            .save_receiver_progress(&authority, &progress)
            .await
            .map_err(|_| ReceiverStartError::Unresolved)?;
        self.current_delivery_attachment_locked(state).await?;
        let current = if matches!(
            outcome,
            ReceiverProgressOutcome::Stale | ReceiverProgressOutcome::Conflict
        ) {
            let reference = &self.0.intent.recipe.reference;
            let watch = state
                .store
                .remote_watch(
                    reference.import_id,
                    reference.library_id.clone(),
                    reference.item_id.clone(),
                    user_id,
                )
                .await
                .map_err(|_| ReceiverStartError::Unresolved)?;
            self.current_delivery_attachment_locked(state).await?;
            watch.map(|watch| watch.sequence)
        } else {
            None
        };
        Ok((outcome, current))
    }
    async fn wait_confirmed_end(&self, session: Uuid) -> Result<(), ReceiverStartError> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(35);
        loop {
            let changed = self.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let owned = self.0.state.lock().expect("receiver owner");
                if owned
                    .end_confirmation
                    .as_ref()
                    .is_some_and(|proof| proof.session_id() == session)
                {
                    return Ok(());
                }
                // A retirement owner that stopped without this receipt has
                // ended; no later change can produce it.
                if owned.retired {
                    return Err(ReceiverStartError::Unresolved);
                }
            }
            tokio::time::timeout_at(deadline, changed)
                .await
                .map_err(|_| ReceiverStartError::Unresolved)?;
        }
    }
    /// Why a response could not be handed over. Once the attempt is ending,
    /// what the check itself saw is only its cleanup: the reason is the one
    /// its owner ended on, or that it was stopped.
    fn ended_as(
        &self,
        owned: &ReceiverStartState,
        error: ReceiverStartError,
    ) -> ReceiverStartError {
        if let Some(Err(ended)) = &owned.start {
            return ended.as_start_result();
        }
        if owned.retirement_started || self.0.stop.is_cancelled() {
            return ReceiverStartReason::Stopped.into();
        }
        error
    }
    /// Hand the ready response to its accepted writer. Every check here is
    /// this one response's, so its failure names its own step, not the
    /// owner's.
    pub(crate) async fn protect_start_response(
        &self,
        state: Arc<AppState>,
        connection: &crate::SharingConnectionCancellation,
        response: axum::response::Response,
    ) -> Result<axum::response::Response, (ReceiverStartStep, ReceiverStartError)> {
        use futures_util::StreamExt;
        let at = |step| {
            move |error| {
                let owned = self.0.state.lock().expect("receiver owner");
                (step, self.ended_as(&owned, error))
            }
        };
        self.current_delivery_attachment(&state)
            .await
            .map_err(at(ReceiverStartStep::ResponseAttachment))?;
        self.current_source_status(&state)
            .await
            .map_err(at(ReceiverStartStep::ResponseSourceStatus))?;
        self.current_delivery_attachment(&state)
            .await
            .map_err(at(ReceiverStartStep::ResponseRecheck))?;
        let guard = self
            .retain_delivery_connection(state, connection, Instant::now() + budget::CONTROL)
            .await
            .map_err(at(ReceiverStartStep::ResponseIngress))?;
        {
            let mut owned = self.0.state.lock().expect("receiver owner");
            if owned.abandonment_claimed || owned.retirement_started || owned.dispatch_closed {
                return Err((
                    ReceiverStartStep::ResponseClaim,
                    self.ended_as(&owned, ReceiverStartError::Ending),
                ));
            }
            owned.start_response_claimed = true;
        }
        let (parts, body) = response.into_parts();
        let stream = body.into_data_stream().map(move |frame| {
            let _accepted_writer = &guard;
            frame
        });
        Ok(axum::http::Response::from_parts(
            parts,
            axum::body::Body::from_stream(stream),
        ))
    }
    pub(crate) async fn retain_delivery_connection(
        &self,
        state: Arc<AppState>,
        connection: &crate::SharingConnectionCancellation,
        deadline: Instant,
    ) -> Result<Arc<dyn Send + Sync>, ReceiverStartError> {
        let (route, proof) = {
            let _lease_observation = self.0.lease_observation.lock().await;
            let incarnation = self.0.intent.recipe.source_request_id;
            let route = state
                .store
                .media_session_route_by_incarnation(&incarnation.to_string())
                .await
                .map_err(|_| ReceiverStartReason::StoreUnavailable)?
                .ok_or(ReceiverStartReason::AuthorityAbsent)?;
            let proof = state
                .store
                .receiver_relay_read_authority(&route)
                .await
                .map_err(|_| ReceiverStartReason::StoreUnavailable)?
                .ok_or(ReceiverStartReason::AuthorityAbsent)?;
            (route, proof)
        };
        let ingress = receiver_forward_admit(
            state.clone(),
            &route,
            &proof,
            connection,
            deadline.min(Instant::now() + budget::CONTROL),
        )
        .await?;
        let local = self.retain_accepted_connection(state, connection)?;
        Ok(Arc::new((local, ingress)))
    }
    pub(crate) fn retain_accepted_connection(
        &self,
        state: Arc<AppState>,
        connection: &crate::SharingConnectionCancellation,
    ) -> Result<Arc<dyn Send + Sync>, ReceiverStartError> {
        let (guard, new_monitor) = self.0.bodies.reserve_connection(connection)?;
        if !new_monitor {
            return Ok(guard);
        }
        // Capture tokens and the closure observer only: capturing the monitor
        // owner itself would form an Arc -> JoinHandle -> Arc cycle.
        let cancel = connection.0.clone();
        let drain = connection.drain_token();
        let closed = connection.closed();
        let actor = self.clone();
        let retained = guard.clone();
        if connection.monitor(async move {
            // Held for the monitor's whole life: its custody of this
            // connection ends only when the future does.
            let custody = retained;
            // One outage budget for this connection's whole life.
            let mut span = crate::serving_fence::UnknownSpan::default();
            let mut serving = state.cluster.subscribe_authority();
            // Looks happen when an authority table changes, the serving
            // fence moves, or the lease or the original login lapses; at
            // most once a second (A6 M3). The connection was admitted on a
            // look made before any watch existed, so the first look waits
            // one interval.
            let mut watch = plurx_core::store::SharingWatch::Interval;
            let mut looked = tokio::time::Instant::now();
            let mut login_expires_at_ms = None;
            'monitor: loop {
                {
                    // Pinned once per wait: an interval watch keeps its own
                    // deadline across re-sleeps for a moved lease.
                    let mut changed = std::pin::pin!(watch.changed());
                    loop {
                        let due = actor.delivery_deadline_ms(login_expires_at_ms);
                        tokio::select! {
                            () = closed.wait() => return,
                            () = actor.0.stop.cancelled() => break 'monitor,
                            () = changed.as_mut() => break,
                            Ok(()) = serving.changed() => break,
                            () = tokio::time::sleep(until_past(due, clock_ms())) => {
                                // A renewal moved the lease past this wake: no look.
                                if lapsed(actor.delivery_deadline_ms(login_expires_at_ms), clock_ms()) {
                                    break;
                                }
                            }
                        }
                    }
                }
                tokio::select! {
                    () = closed.wait() => return,
                    () = actor.0.stop.cancelled() => break 'monitor,
                    () = tokio::time::sleep_until(looked + Duration::from_secs(1)) => {}
                }
                // Re-armed before the look it follows.
                watch = state.cluster.watch(RECEIVER_CONNECTION_WATCH);
                looked = tokio::time::Instant::now();
                // Original B login and exact delivery binding remain required
                // while a writer has queued bytes, including after Body EOF.
                let current = actor.current_delivery_attachment(&state).await;
                if let Ok((authority, _, _)) = &current {
                    login_expires_at_ms = authority
                        .login_expires_at_s()
                        .map(|seconds| seconds.saturating_mul(1000));
                }
                let mut observed = delivery_observation(&current);
                if observed.is_unknown() {
                    let look = || async {
                        delivery_observation(&actor.current_delivery_attachment(&state).await)
                    };
                    observed = tokio::select! {
                        () = closed.wait() => return,
                        () = actor.0.stop.cancelled() => break,
                        outcome = span.resolve(
                            &mut serving,
                            tokio::time::Instant::now(),
                            Duration::from_secs(1),
                            look,
                            crate::sharing::SharingObservation::is_unknown,
                        ) => match outcome {
                            crate::serving_fence::SpanOutcome::Known(observed) => observed,
                            crate::serving_fence::SpanOutcome::Expired
                            | crate::serving_fence::SpanOutcome::Closed => {
                                tracing::warn!(target: "plurx::sharing", "receiver delivery authority stayed unknown past the session grace; retiring as an outage");
                                actor.begin_outage_retirement(state.clone());
                                break;
                            }
                        },
                    };
                }
                match observed {
                    crate::sharing::SharingObservation::Current => {}
                    crate::sharing::SharingObservation::Ending => break,
                    crate::sharing::SharingObservation::Revoked
                    | crate::sharing::SharingObservation::Unknown => {
                        actor.begin_retirement(state.clone(), plurx_core::sharing_receiver_retirement::ReceiverRetirementReason::Revoked);
                        break;
                    }
                }
            }
            // A session handed over to its own viewer's successor (superseded
            // or a withdrawn successor) owes nothing to this transport once
            // none of its writers is still on it: the connection may be
            // carrying the commit answer or the successor's own media, so it
            // is released, not cut. Admission is already closed, so no writer
            // can join after this count. Every other reason, or a writer still
            // in flight, preserves every accepted stream through graceful
            // drain; hard revocation still cuts the transport.
            if !actor.0.retirement_cuts_transports() && Arc::strong_count(&custody) == 1 {
                return;
            }
            if actor.0.retirement_cuts_transports() {
                cancel.cancel();
            } else {
                drain.cancel();
            }
            closed.wait().await;
        }).is_err() {
            connection.0.cancel();
            return Err(ReceiverStartError::Capacity);
        }
        Ok(guard)
    }
    fn channel(&self, state: &AppState, received: &ReceivedSource) -> Arc<SourceChannel> {
        use plurxd_app::sharing_client::PeerEgress;
        let scope = &self.0.intent.scope;
        let channel = state.sharing.receiver_starts.channels.get(
            scope.import_id,
            &received.endpoint,
            plurx_core::sharing::SharingIdentity {
                server_id: scope.source_server_id,
                catalogue_epoch: scope.catalogue_epoch,
                created_at_ms: 0,
            },
            state.sharing.peer_egress(),
        );
        let mut held = self.0.channels.lock().expect("session Source channels");
        if !self.0.stop.is_cancelled() && !held.iter().any(|c| Arc::ptr_eq(c, &channel)) {
            held.push(channel.clone());
        }
        channel
    }
    fn channel_request(
        &self,
        guard: Arc<dyn Send + Sync>,
        deadline: Instant,
    ) -> ChannelRequest<'_> {
        ChannelRequest {
            guard,
            deadline,
            stop: &self.0.stop,
        }
    }
    async fn open_source_resource(
        &self,
        state: &AppState,
        resource: &plurx_core::sharing_resources::SharingHlsResource,
        range: Option<plurxd_app::sharing_client::ResourceRange>,
        deadline: Instant,
    ) -> Result<(crate::sharing_client::SourcePeerResource, bool), ReceiverStartError> {
        let lifetime: Arc<dyn Send + Sync> = self.0.bodies.reserve()?;
        let actor = self.clone();
        let state = state.clone();
        let key = (resource.as_str().to_owned(), range);
        let resource = resource.clone();
        self.0
            .requests
            .media
            .open(key, deadline, move |wait| async move {
                actor
                    .open_source_resource_owned(&state, &resource, range, lifetime, deadline, &wait)
                    .await
            })
            .await
            .map(|(head, body)| {
                let supports_range = head.supports_range;
                (head.with_body(body), supports_range)
            })
    }
    async fn open_source_resource_owned(
        &self,
        state: &AppState,
        resource: &plurx_core::sharing_resources::SharingHlsResource,
        range: Option<plurxd_app::sharing_client::ResourceRange>,
        lifetime: Arc<dyn Send + Sync>,
        deadline: Instant,
        wait: &budget::SourceWait,
    ) -> Result<
        (
            plurxd_app::sharing_client::SourceResourceHead,
            axum::body::Body,
        ),
        ReceiverStartError,
    > {
        let (_, _, received) = self.current_delivery_attachment(state).await?;
        let known = received
            .lineage()
            .map_err(|_| ReceiverStartError::Unresolved)?;
        let channel = self.channel(state, &received);
        let opened = wait
            .during(channel.resource_with_origin(ChannelResource {
                request: self.channel_request(lifetime, deadline),
                credential: &received.credential,
                viewer: &received.viewer_hash,
                session: &self.0.peer_session,
                known: &known,
                resource,
                range,
            }))
            .await;
        if let Err(plurxd_app::sharing_client::ResourceFailure::Response { error, .. }) = &opened {
            self.observe_terminal(state, error)?;
        }
        if let Some(at) = channel.last_authenticated_at() {
            // Other sessions can use this channel. Transport contact alone
            // must never extend this session's progress window.
            self.0.contact.observe_channel(at.into());
        }
        // Source IO can park. Reobserve the original B login, exact route,
        // current binding and delivery grant before returning bytes or retry.
        self.current_delivery_attachment(state).await?;
        opened.map_err(|error| self.resource_failure(resource.kind(), error))
    }

    fn resource_failure(
        &self,
        kind: plurx_core::sharing_resources::SharingHlsResourceKind,
        failure: plurxd_app::sharing_client::ResourceFailure,
    ) -> ReceiverStartError {
        use plurxd_app::sharing_client::{PeerError, ResourceFailure};
        match failure {
            ResourceFailure::Acquisition(error) => self.dial_failure(error),
            ResourceFailure::Response {
                error: PeerError::Busy { retry_after_secs },
                ..
            } => ReceiverStartError::ResourceBusy { retry_after_secs },
            ResourceFailure::Response {
                error: PeerError::Rejected(axum::http::StatusCode::UNPROCESSABLE_ENTITY),
                negotiated,
            } if negotiated
                || matches!(
                    kind,
                    plurx_core::sharing_resources::SharingHlsResourceKind::SubtitlePlaylist { .. }
                        | plurx_core::sharing_resources::SharingHlsResourceKind::SubtitleSegment { .. }
                ) =>
            {
                ReceiverStartError::Unsupported
            }
            ResourceFailure::Response { negotiated, error } => live_failure(negotiated, error),
        }
    }
    async fn current_source_status(
        &self,
        state: &AppState,
    ) -> Result<crate::sharing_client::SourceStatusReceipt, ReceiverStartError> {
        let lifetime: Arc<dyn Send + Sync> = self.0.bodies.reserve()?;
        self.current_source_status_owned(state, lifetime).await
    }
    async fn current_source_status_owned(
        &self,
        state: &AppState,
        lifetime: Arc<dyn Send + Sync>,
    ) -> Result<crate::sharing_client::SourceStatusReceipt, ReceiverStartError> {
        if self.0.stop.is_cancelled() {
            tracing::warn!(target: "plurx::sharing", stage = "stopped", error_class = "owner_stopped", operation = "status", "receiver Source exchange refused");
            return Err(ReceiverStartError::Ending);
        }
        // Current B policy precedes the network operation; every following
        // committing writer still obtains and repeats its own fresh guard.
        state
            .store
            .prepare_receiver_session_authority(self.0.intent.clone())
            .await
            .map_err(|_| {
                tracing::warn!(target: "plurx::sharing", stage = "authority_read", error_class = "store", operation = "status", "receiver Source exchange refused");
                ReceiverStartError::Unknown
            })?
            .ok_or(ReceiverStartError::from(ReceiverStartReason::AuthorityAbsent))
            .inspect_err(|_| {
                tracing::warn!(target: "plurx::sharing", stage = "authority_read", error_class = "authority_absent", operation = "status", "receiver Source exchange refused");
            })?;
        let received = self
            .0
            .state
            .lock()
            .expect("receiver owner")
            .received
            .clone()
            .ok_or(ReceiverStartError::from(ReceiverStartReason::SourceHandleAbsent))
            .inspect_err(|_| {
                tracing::warn!(target: "plurx::sharing", stage = "retained_received", error_class = "absent", operation = "status", "receiver Source exchange refused");
            })?;
        let deadline = Instant::now() + forwarding::CONTROL_BUDGET;
        let mut peer = self
            .channel(state, &received)
            .status(self.channel_request(lifetime, deadline))
            .await
            .map_err(|error| {
                log_source_status_peer_failure("verified_peer", error);
                self.dial_failure(error)
            })?;
        let negotiated = self.observe_peer(&mut peer);
        let known = received
            .lineage()
            .map_err(|_| {
                tracing::warn!(target: "plurx::sharing", stage = "lineage", error_class = "invalid", operation = "status", "receiver Source exchange refused");
                ReceiverStartError::from(ReceiverStartReason::SourceAnswerInvalid)
            })?;
        tokio::time::timeout_at(
            deadline.into(),
            peer.file_status(
                &received.credential,
                &received.viewer_hash,
                &self.0.peer_session,
                &known,
            ),
        )
        .await
        .map_err(|_| ReceiverStartError::PeerUnavailable)?
        .inspect(|_| self.0.contact.session_progress())
        .map_err(|error| {
            if let Err(terminal) = self.observe_terminal(state, &error) {
                return terminal;
            }
            log_source_status_peer_failure("status_exchange", error);
            #[cfg(test)]
            eprintln!("B real Source status exchange error={error:?}");
            live_failure(negotiated, error)
        })
    }
    fn close_dispatch(&self) {
        self.0.state.lock().expect("receiver owner").dispatch_closed = true;
        self.0.stop.cancel();
    }
    // Only an independently owned retirement task may await this operation.
    // A missing handle, panic or cancelled task remains unresolved.
    async fn join_start_for_cleanup(&self) -> Result<JoinedReceiverStart, ReceiverStartError> {
        self.close_dispatch();
        let task = self
            .0
            .start_task
            .lock()
            .expect("receiver start task")
            .take()
            .ok_or(ReceiverStartError::Unresolved)?;
        task.await.map_err(|_| ReceiverStartError::Unresolved)?;
        Ok(JoinedReceiverStart(self.0.clone()))
    }
    // Called only by the independently owned retirement task. This exchange
    // retains Source facts; it cannot release B metadata or body ownership.
    // Only an authenticated, definitive Source refusal is terminal.
    async fn request_source_end(
        &self,
        state: &AppState,
        joined: &JoinedReceiverStart,
        deadline: Instant,
    ) -> Result<Arc<crate::sharing_client::SourceEndReceipt>, retirement::RetirementStep> {
        use retirement::RetirementStep;
        if !Arc::ptr_eq(&self.0, &joined.0) {
            return Err(RetirementStep::Refused);
        }
        let (dispatched, received) = {
            let owner = self.0.state.lock().expect("receiver owner");
            if let Some(receipt) = &owner.confirmed_source_end {
                return Ok(receipt.clone());
            }
            (
                owner.dispatched.clone().ok_or(RetirementStep::Refused)?,
                owner.received.clone(),
            )
        };
        let known = received
            .as_ref()
            .map(|source| source.lineage())
            .transpose()
            .map_err(|_| RetirementStep::Refused)?;
        let receipt = Arc::new(
            crate::sharing_client::CleanupPeerConnection::end_for_session(
                state.store.as_ref(),
                &state.sharing,
                &self.0.intent,
                &dispatched.endpoint,
                &dispatched.credential,
                &dispatched.viewer_hash,
                &self.0.peer_session,
                known.as_ref(),
                tokio::time::Instant::from_std(deadline),
            )
            .await
            .map_err(RetirementStep::from_source_end)?,
        );
        // Preserve the authenticated result before a subsequent Store await.
        let mut owner = self.0.state.lock().expect("receiver owner");
        Ok(owner.confirmed_source_end.get_or_insert(receipt).clone())
    }
    /// Whether this attempt has been genuinely abandoned: it has no waiter,
    /// no accepted Start writer claimed its result, its retirement has not
    /// already begun, and no retry can still rejoin it. This is the one place
    /// that decides abandonment; its End is the ordinary retirement owner's.
    ///
    /// Only an attempt whose viewer sent its start clock can be abandoned,
    /// and only once its fixed rejoin window has ended. Inside the window a
    /// viewer told a typed "not yet" is between re-posts of the same
    /// `request_id`, so an empty waiter count is that gap. A clockless client
    /// (today's native players) has no such contract: it may time out its
    /// request and re-post the same `request_id` whenever it likes, so its
    /// attempt is never retired on a dropped waiter and keeps today's
    /// lifetime, ended by its owner.
    fn abandoned_before_delivery(entry: &ReceiverStartInner, owned: &ReceiverStartState) -> bool {
        let window_ended = entry
            .rejoin_window
            .get()
            .is_some_and(|window| tokio::time::Instant::now() >= *window);
        window_ended
            && owned.waiters == 0
            && !owned.start_response_claimed
            && !owned.abandonment_claimed
            && !matches!(owned.start, Some(Err(_)))
            && !owned.retirement_started
    }
    fn retire_if_abandoned(&self, state: Arc<AppState>) {
        let abandoned = {
            let mut owned = self.0.state.lock().expect("receiver owner");
            if Self::abandoned_before_delivery(&self.0, &owned) {
                // Response admission cannot claim the result between this
                // decision and begin_retirement acquiring the owner mutex.
                owned.abandonment_claimed = true;
                true
            } else {
                false
            }
        };
        if abandoned {
            self.begin_retirement(
                state,
                plurx_core::sharing_receiver_retirement::ReceiverRetirementReason::Revoked,
            );
        }
    }
    /// Register an HTTP waiter. When the last waiter of an unclaimed,
    /// clocked Start goes away after its rejoin window (or the window ends
    /// before any writer claimed it), the attempt goes to its single
    /// retirement owner, which sends the Source its End and frees the
    /// Source's registry slot and source-copy permit.
    pub(crate) fn join_waiter(&self, state: Arc<AppState>) -> ReceiverWaiter {
        self.0.state.lock().expect("receiver owner").waiters += 1;
        ReceiverWaiter {
            actor: self.clone(),
            state,
        }
    }
    /// Keep the waiter through accepted response admission, including all of
    /// its authority awaits. Dropping a successful readiness wait alone must
    /// neither abandon it before admission nor claim a response never sent.
    pub(crate) async fn wait_published(
        &self,
        state: &Arc<AppState>,
        deadline: Instant,
        retryable: bool,
    ) -> Result<(ReceiverPublished, ReceiverWaiter), ReceiverStartError> {
        let waiter = self.join_waiter(Arc::clone(state));
        let response = self.wait_ready(deadline, retryable).await?;
        Ok((response, waiter))
    }
    /// Where this attempt's owner is, or where its failure stopped it.
    pub(crate) fn step(&self) -> ReceiverStartStep {
        self.0.state.lock().expect("receiver owner").step
    }
    /// Wait for this attempt's outcome until `deadline`. With `retryable`
    /// (the viewer sent its start clock), the wait ending first, or a fresh
    /// Source "not yet" arriving during it, answers [`ReceiverStartError::NotYet`]
    /// and leaves the attempt running for the viewer's retry to rejoin, as a
    /// local create answers `startup_timeout`. Without it, today's `Deadline`.
    pub(crate) async fn wait_ready(
        &self,
        deadline: Instant,
        retryable: bool,
    ) -> Result<ReceiverPublished, ReceiverStartError> {
        let seen = self
            .0
            .state
            .lock()
            .expect("receiver owner")
            .source_retry
            .map_or(0, |(count, _)| count);
        loop {
            let changed = self.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let owned = self.0.state.lock().expect("receiver owner");
                if let Some(result) = owned.start.clone() {
                    return result;
                }
                if let Some((count, retry)) = owned.source_retry {
                    if retryable && count != seen {
                        return Err(ReceiverStartError::NotYet(retry));
                    }
                }
            }
            // A failed owner stores its typed result and only then begins
            // the retirement that stops it, so a stop is read after the
            // result: before it, the Source's own refusal of the title was
            // answered as "unresolved".
            if self.0.stop.is_cancelled() {
                return Err(ReceiverStartReason::Stopped.into());
            }
            if tokio::time::timeout_at(deadline.into(), changed)
                .await
                .is_err()
            {
                return Err(if retryable {
                    ReceiverStartError::NotYet(crate::sharing_client::StartRetry {
                        code: crate::sharing_client::StartRetryCode::StartupTimeout,
                        retry_after_secs: crate::http::hls::CREATE_STILL_STARTING_RETRY_AFTER_SECS,
                    })
                } else {
                    ReceiverStartError::Deadline
                });
            }
        }
    }
}
/// An HTTP waiter for a shared Start. Dropping it is the only signal that a
/// viewer left; see `ReceiverStartActor::abandoned_before_delivery`.
pub(crate) struct ReceiverWaiter {
    actor: ReceiverStartActor,
    state: Arc<AppState>,
}
impl Drop for ReceiverWaiter {
    fn drop(&mut self) {
        {
            let mut owned = self.actor.0.state.lock().expect("receiver owner");
            owned.waiters = owned.waiters.saturating_sub(1);
        }
        self.actor.retire_if_abandoned(self.state.clone());
    }
}
// Poll one in-flight status call alongside the existing local renewal
// clock. A temporary answer never authorizes media or delays local checks.
async fn next_renewal<F, T>(
    renewal: &mut tokio::time::Interval,
    probes: &mut futures_util::stream::FuturesUnordered<F>,
) -> Result<(), ReceiverStartError>
where
    F: std::future::Future<Output = Result<T, ReceiverStartError>>,
{
    use futures_util::StreamExt;
    loop {
        tokio::select! {
            biased;
            Some(answer) = probes.next(), if !probes.is_empty() => match answer {
                Ok(_) | Err(ReceiverStartError::PeerUnavailable | ReceiverStartError::LiveRetry(_) | ReceiverStartError::Unknown) => {}
                Err(error) => return Err(error),
            },
            _ = renewal.tick() => return Ok(()),
        }
    }
}

fn renewal_decision(
    local: Result<(), ReceiverStartError>,
    lease_expires_at_ms: i64,
    now_ms: i64,
    contact: &Contact,
) -> Result<(), ReceiverStartError> {
    match local {
        Ok(()) => {}
        Err(ReceiverStartError::Unknown) if lease_expires_at_ms > now_ms + 10_000 => {
            tracing::warn!(target: "plurx::sharing", "receiver lease renewal deferred; retrying inside the lease");
        }
        Err(error) => return Err(error),
    }
    let grace =
        Duration::from_millis(crate::transcode::source_actor::SOURCE_SESSION_LEASE_MS as u64);
    if contact
        .last_progress_at()
        .is_none_or(|last| last.elapsed() >= grace)
    {
        return Err(ReceiverStartError::PeerUnavailable);
    }
    Ok(())
}

async fn run_owner(
    state: Arc<AppState>,
    entry: Arc<ReceiverStartInner>,
    source_wrapper: String,
) -> Result<(), ReceiverStartError> {
    let intent = &entry.intent;
    let playback_id = crate::sharing::receiver_playback_id(&intent.recipe);
    let principal = PlaybackPrincipal::LocalUser {
        user_id: intent.user_id,
    };
    let incarnation = intent.recipe.source_request_id;
    entry.enter(ReceiverStartStep::Authority);
    let now = clock_ms();
    let _authority = state
        .store
        .prepare_receiver_session_authority(intent.clone())
        .await
        .map_err(|_| ReceiverStartReason::StoreUnavailable)?
        .ok_or(ReceiverStartReason::AuthorityAbsent)?;
    entry.enter(ReceiverStartStep::RequestClaim);
    entry.state.lock().expect("receiver owner").claim = ReceiverClaimStage::Claiming;
    match state
        .store
        .claim_media_session_request(
            &principal,
            &entry.request_id,
            &entry.fingerprint,
            &playback_id,
            &incarnation.to_string(),
            now,
            now + 30_000,
        )
        .await
        .map_err(|_| ReceiverStartReason::StoreUnavailable)?
    {
        MediaSessionRequestClaim::Acquired { incarnation_id }
            if incarnation_id == incarnation.to_string() =>
        {
            entry.state.lock().expect("receiver owner").claim = ReceiverClaimStage::Acquired;
        }
        // A durable reply or missing process-local actor is never producer proof.
        MediaSessionRequestClaim::InFlight { .. } | MediaSessionRequestClaim::Resolved(_) => {
            entry.state.lock().expect("receiver owner").claim = ReceiverClaimStage::NotAcquired;
            return Err(ReceiverStartReason::RequestClaimed.into());
        }
        MediaSessionRequestClaim::Conflict | MediaSessionRequestClaim::Overloaded => {
            entry.state.lock().expect("receiver owner").claim = ReceiverClaimStage::NotAcquired;
            return Err(ReceiverStartError::Conflict);
        }
        MediaSessionRequestClaim::Acquired { .. } => {
            return Err(ReceiverStartReason::RequestClaimed.into())
        }
    }
    entry.enter(ReceiverStartStep::OwnerAssignment);
    entry.state.lock().expect("receiver owner").claim =
        ReceiverClaimStage::Assigning(state.node_id.clone());
    if !state
        .store
        .assign_media_session_request_owner(
            &principal,
            &entry.request_id,
            &incarnation.to_string(),
            &state.node_id,
            clock_ms(),
        )
        .await
        .map_err(|_| ReceiverStartReason::StoreUnavailable)?
    {
        return Err(ReceiverStartReason::WriteRefused.into());
    }
    entry.state.lock().expect("receiver owner").claim =
        ReceiverClaimStage::Assigned(state.node_id.clone());
    // This row's origin is the receiver session's own, not the Source copy's:
    // the resume travels only in the client's complete request, and the
    // Source's declared `media_origin_ms` (a seeked copy's landing) reaches
    // the client in the Start response unchanged.
    entry.enter(ReceiverStartStep::Activation);
    let now = clock_ms();
    let activation = MediaSessionActivation {
        incarnation_id: incarnation.to_string(),
        session_id: Uuid::new_v4().to_string(),
        principal,
        playback_id,
        recovery_epoch: Uuid::new_v4().to_string(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: true,
        request_id: Some(entry.request_id.clone()),
        request_fingerprint: entry.fingerprint.clone(),
        owner_node_id: state.node_id.clone(),
        recipe_json: serde_json::to_string(&intent.recipe)
            .map_err(|_| ReceiverStartError::Conflict)?,
        response_json: "{}".into(),
        publication_ready_at_ms: MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms: now,
        lease_expires_at_ms: now + 30_000,
        expected_desired_revision: None,
    };
    let authority = state
        .store
        .prepare_receiver_session_authority(intent.clone())
        .await
        .map_err(|_| ReceiverStartReason::StoreUnavailable)?
        .ok_or(ReceiverStartReason::AuthorityAbsent)?;
    // Retain the planned immutable tuple before the activation await so an
    // unknown commit cannot erase the metadata cleanup obligation.
    entry
        .state
        .lock()
        .expect("receiver owner")
        .planned_activation = Some(activation.clone());
    let route = state
        .store
        .activate_receiver_media_session(&authority, &activation)
        .await
        .map_err(|_| ReceiverStartReason::StoreUnavailable)?
        .ok_or(ReceiverStartError::Conflict)?
        .route;
    entry.state.lock().expect("receiver owner").owner = Some(ReceiverSourceOwner {
        incarnation_id: incarnation,
        session_id: Uuid::parse_str(&route.session_id)
            .map_err(|_| ReceiverStartReason::RecordInvalid)?,
        owner_node_id: state.node_id.clone(),
        owner_epoch: route.owner_epoch,
        request_id: entry.request_id.clone(),
        now_ms: clock_ms(),
        lease_expires_at_ms: route.lease_expires_at_ms,
    });
    let mut pending = ReceiverPendingRenewal {
        incarnation_id: route.incarnation_id.clone(),
        owner_node_id: state.node_id.clone(),
        owner_epoch: route.owner_epoch,
        request_id: entry.request_id.clone(),
        now_ms: clock_ms(),
        lease_expires_at_ms: route.lease_expires_at_ms,
    };
    let dispatch_owner = pending.clone();
    let dispatch_entry = entry.clone();
    let retry_entry = entry.clone();
    // Only B's prepared-successor owner can retain this true bit: public B
    // ingress rejects it, and ordinary Start retries keep their old policy.
    let processed_successor = entry
        .state
        .lock()
        .expect("receiver owner")
        .prepared
        .is_some()
        && serde_json::from_str::<serde_json::Value>(&entry.intent.recipe.request_json)
            .ok()
            .and_then(|value| {
                value
                    .get("processed_upgrade")
                    .and_then(serde_json::Value::as_bool)
            })
            == Some(true);
    entry.enter(ReceiverStartStep::SourceConnect);
    // Nothing else holds this attempt's bodies yet, so the only refusal is a
    // registry its retirement already closed.
    let connection_lifetime: Arc<dyn Send + Sync> = entry
        .bodies
        .reserve()
        .map_err(|_| ReceiverStartReason::Stopped)?;
    let start = state.sharing.start_file_source(
        &state,
        intent,
        &dispatch_owner,
        crate::sharing::ReceiverSourceStartRequest {
            request_json: &source_wrapper,
            connection_lifetime: connection_lifetime.clone(),
            clock: entry.clock.get(),
            rejoin_window: entry.rejoin_window.get().copied(),
        },
        move |credential, viewer, endpoint| {
            dispatch_entry.retain_dispatch(DispatchedSource {
                credential: plurx_core::secrets::Secret::from_cleartext(credential.expose()),
                viewer_hash: viewer.to_owned(),
                endpoint: endpoint.clone(),
            })
        },
        move |retry| {
            // The Source keeps its entry for this request alive; so does B.
            // The waiters present now take this answer, typed, and the owner
            // re-posts an ordinary Start unless stopped. A processed
            // successor returns this answer to the predecessor's capacity
            // wait, so its next trial uses the viewer's current position.
            let mut owned = retry_entry.state.lock().expect("receiver owner");
            let count = owned.source_retry.map_or(0, |(count, _)| count) + 1;
            owned.source_retry = Some((count, retry));
            drop(owned);
            retry_entry.changed.notify_waiters();
            !processed_successor && !retry_entry.stop.is_cancelled()
        },
    );
    tokio::pin!(start);
    let mut timer = tokio::time::interval(Duration::from_secs(10));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut pending_authorized = true;
    // The owner holds the rejoin window's end. A viewer who left inside it
    // dropped its last waiter while the attempt was still rejoinable, so the
    // one abandonment decision is asked again when the window ends, whether
    // or not B authority is still renewing.
    let rejoin_window = entry.rejoin_window.get().copied();
    let mut rejoin_open = rejoin_window.is_some();
    let result = loop {
        tokio::select! {
            result = &mut start => break result.map_err(|error| match error {
                ReceiverSourceStartError::Local(reason) => reason.into(),
                ReceiverSourceStartError::Peer(error) => match error {
                    crate::sharing_client::PeerError::DolbyVisionUnsupported => ReceiverStartError::DolbyVisionUnsupported,
                    crate::sharing_client::PeerError::SourceRefused { code, .. } => {
                        log_source_peer_failure("start", "start_exchange", error);
                        ReceiverStartError::SourceRefused(code)
                    }
                    error @ (crate::sharing_client::PeerError::StartNotPrepared { .. }
                        | crate::sharing_client::PeerError::StartNotYet { .. }
                        | crate::sharing_client::PeerError::Busy { .. }) if processed_successor => {
                        ReceiverStartError::NotYet(crate::sharing_client::StartRetry::from_peer(error)
                            .expect("typed processed Start refusal"))
                    },
                    // A retryable answer that escaped the re-post loop: the
                    // attempt was stopped, or the viewer's whole window is
                    // spent and nobody is left to retry.
                    crate::sharing_client::PeerError::StartNotPrepared { .. }
                    | crate::sharing_client::PeerError::StartNotYet { .. }
                    | crate::sharing_client::PeerError::Busy { .. } if entry.stop.is_cancelled() => {
                        ReceiverStartReason::Stopped.into()
                    }
                    crate::sharing_client::PeerError::StartNotPrepared { .. }
                    | crate::sharing_client::PeerError::StartNotYet { .. }
                    | crate::sharing_client::PeerError::Busy { .. } => ReceiverStartError::Deadline,
                    other => {
                        log_source_peer_failure("start", "start_exchange", other);
                        peer_failure(other)
                    }
                },
            })?,
            _ = entry.stop.cancelled(), if pending_authorized => pending_authorized = false,
            _ = tokio::time::sleep_until(rejoin_window.unwrap_or_else(tokio::time::Instant::now)), if rejoin_open => {
                rejoin_open = false;
                ReceiverStartActor(entry.clone()).retire_if_abandoned(state.clone());
            }
            _ = timer.tick(), if pending_authorized => {
                let renewed = async {
                    let authority = state.store.prepare_receiver_session_authority(intent.clone()).await
                        .map_err(|_| ReceiverStartReason::StoreUnavailable)?.ok_or(ReceiverStartReason::AuthorityAbsent)?;
                    pending.now_ms = clock_ms();
                    pending.lease_expires_at_ms = pending.now_ms + 30_000;
                    state.store.renew_pending_receiver_session(&authority, &pending).await
                        .map_err(|_| ReceiverStartError::from(ReceiverStartReason::StoreUnavailable))
                }.await;
                if renewed != Ok(true) {
                    // Losing B authority cannot cancel an already-sent Source
                    // Start and discard its eventual physical cleanup handle.
                    pending_authorized = false;
                } else if let Some(owner) = &mut entry.state.lock().expect("receiver owner").owner {
                    owner.now_ms = pending.now_ms;
                    owner.lease_expires_at_ms = pending.lease_expires_at_ms;
                }
            }
        }
    };
    let (source_incarnation, start) = match result.source {
        crate::http::sharing_direct_wire::DecodedSourceStart::Hls(decoded) => {
            let (_, incarnation, response) = (*decoded).into_parts();
            (incarnation, ReceivedStart::Hls(Box::new(response)))
        }
        crate::http::sharing_direct_wire::DecodedSourceStart::Direct(decoded) => {
            let (_, incarnation, direct) = decoded.into_parts();
            (incarnation, ReceivedStart::Direct(direct))
        }
    };
    let received = Arc::new(ReceivedSource {
        credential: result.credential,
        viewer_hash: result.viewer_hash,
        endpoint: result.endpoint,
        incarnation: source_incarnation,
        receiver_presentation_affirmed: result.receiver_presentation_affirmed,
        start,
    });
    entry.state.lock().expect("receiver owner").received = Some(received.clone());
    if entry.stop.is_cancelled() {
        return Err(ReceiverStartReason::Stopped.into());
    }
    entry.enter(ReceiverStartStep::Presentation);
    // The presentation received must be the one this recipe asked for, and
    // an HDR grade must be one the viewer's own retained caps present.
    if entry.direct != received.direct().is_some()
        || received.hls().is_some_and(|response| {
            !super::shared_source_playback::receiver_presentation::response_presentable(
                response,
                super::shared_source_playback::receiver_presentation::client_supports_range(
                    &intent.recipe.request_json,
                ),
                received.receiver_presentation_affirmed,
            ) || !crate::http::sharing_start_decode::delivered_range_presentable(
                &intent.recipe.request_json,
                response,
            )
        })
    {
        return Err(ReceiverStartReason::PresentationMismatch.into());
    }
    let (source_session, source_epoch) = received.source_tuple()?;
    entry.enter(ReceiverStartStep::CapabilitySeal);
    let local = state
        .store
        .sharing_identity(clock_ms())
        .await
        .map_err(|_| ReceiverStartReason::StoreUnavailable)?;
    let capability = plurx_core::secrets::Secret::from_cleartext(
        serde_json::to_string(&UpstreamCapsuleOut {
            version: 1,
            reference: &intent.recipe.reference,
            file_id: &intent.recipe.file_id,
            file_revision: &intent.recipe.file_revision,
            source_request_id: incarnation,
            source_session_id: source_session,
            source_incarnation_id: source_incarnation,
            source_owner_epoch: source_epoch,
            viewer_hash: &received.viewer_hash,
            endpoint: &received.endpoint,
            credential: received.credential.expose(),
        })
        .map_err(|_| ReceiverStartReason::RecordInvalid)?,
    );
    let envelope = state
        .sharing
        .key
        .seal_sharing(
            SharingSecretPurpose::Upstream,
            local.server_id,
            intent.scope.import_id,
            capability.expose(),
        )
        .map_err(|_| ReceiverStartReason::RecordInvalid)?;
    let current = state
        .store
        .media_session_route_by_incarnation(&route.incarnation_id)
        .await
        .map_err(|_| ReceiverStartReason::StoreUnavailable)?
        .ok_or(ReceiverStartReason::AuthorityAbsent)?;
    let mut attachment = ReceiverSourceAttachment {
        owner: ReceiverSourceOwner {
            incarnation_id: incarnation,
            session_id: Uuid::parse_str(&route.session_id)
                .map_err(|_| ReceiverStartReason::RecordInvalid)?,
            owner_node_id: state.node_id.clone(),
            owner_epoch: route.owner_epoch,
            request_id: entry.request_id.clone(),
            now_ms: clock_ms(),
            lease_expires_at_ms: current.lease_expires_at_ms,
        },
        binding: ReceiverSourceBinding {
            reference: intent.recipe.reference.clone(),
            file_id: intent.recipe.file_id.clone(),
            file_revision: intent.recipe.file_revision.clone(),
            source_request_id: incarnation,
            source_session_id: source_session,
            source_incarnation_id: source_incarnation,
            capability_envelope: envelope,
        },
    };
    // Retain the received physical lineage before any authority or Store await.
    entry.state.lock().expect("receiver owner").source = Some(attachment.clone());
    entry.enter(ReceiverStartStep::SourceStatus);
    let source_status = ReceiverStartActor(entry.clone())
        .current_source_status_owned(&state, connection_lifetime.clone())
        .await?;
    entry.enter(ReceiverStartStep::Projection);
    let projected = match (received.direct(), source_status.response()) {
        (Some(direct), None) => {
            // Status must still name the received direct session exactly.
            if source_status.direct() != Some(direct) {
                return Err(ReceiverStartReason::SourceAnswerInvalid.into());
            }
            ReceiverPublished::Direct(
                direct::project_direct_start(&state, intent, attachment.owner.session_id, direct)
                    .await?,
            )
        }
        (None, Some(response)) => ReceiverPublished::Hls(Box::new(
            project_shared_start_with_receiver(
                response.clone(),
                source_session,
                attachment.owner.session_id,
                incarnation,
                attachment.owner.owner_epoch,
                received.receiver_presentation_affirmed
                    && super::shared_source_playback::receiver_presentation::client_supports_range(
                        &intent.recipe.request_json,
                    ),
            )
            .map_err(|_| ReceiverStartReason::SourceAnswerInvalid)?,
        )),
        _ => return Err(ReceiverStartReason::SourceAnswerInvalid.into()),
    };
    entry.enter(ReceiverStartStep::Attachment);
    let authority = state
        .store
        .prepare_receiver_session_authority(intent.clone())
        .await
        .map_err(|_| ReceiverStartReason::StoreUnavailable)?
        .ok_or(ReceiverStartReason::AuthorityAbsent)?;
    if state
        .store
        .attach_receiver_source(&authority, &attachment)
        .await
        .map_err(|_| ReceiverStartReason::StoreUnavailable)?
        == ReceiverSourceWrite::Refused
    {
        return Err(ReceiverStartReason::WriteRefused.into());
    }
    entry.enter(ReceiverStartStep::Publication);
    let response_json = serde_json::to_string(
        &serde_json::to_value(&projected).map_err(|_| ReceiverStartReason::RecordInvalid)?,
    )
    .map_err(|_| ReceiverStartReason::RecordInvalid)?;
    let authority = state
        .store
        .prepare_receiver_session_authority(intent.clone())
        .await
        .map_err(|_| ReceiverStartReason::StoreUnavailable)?
        .ok_or(ReceiverStartReason::AuthorityAbsent)?;
    attachment.owner.now_ms = clock_ms();
    if state
        .store
        .publish_receiver_source(
            &authority,
            &ReceiverSourcePublication {
                attachment: attachment.clone(),
                response_json,
            },
        )
        .await
        .map_err(|_| ReceiverStartReason::StoreUnavailable)?
        == ReceiverSourceWrite::Refused
    {
        return Err(ReceiverStartReason::WriteRefused.into());
    }
    entry.enter(ReceiverStartStep::DeliveryGrant);
    // The actual B session UUID remains its bearer capability; persist only
    // its hash and a finite deadline under fresh original-login authority.
    let authority = state
        .store
        .prepare_receiver_session_authority(intent.clone())
        .await
        .map_err(|_| ReceiverStartReason::StoreUnavailable)?
        .ok_or(ReceiverStartReason::AuthorityAbsent)?;
    attachment.owner.now_ms = clock_ms();
    let deadline_ms = authority
        .receiver_delivery_deadline(attachment.owner.lease_expires_at_ms)
        .ok_or(ReceiverStartReason::AuthorityAbsent)?;
    let delivery = plurx_core::sharing_receiver_delivery::ReceiverDeliveryGrant {
        token_hash: plurx_core::auth::hash_token(&attachment.owner.session_id.to_string()),
        deadline_ms,
    };
    if state
        .store
        .issue_receiver_delivery(&authority, &attachment, &delivery)
        .await
        .map_err(|_| ReceiverStartReason::StoreUnavailable)?
        == plurx_core::sharing_receiver_delivery::ReceiverDeliveryWrite::Refused
    {
        return Err(ReceiverStartReason::WriteRefused.into());
    }
    {
        let mut owned = entry.state.lock().expect("receiver owner");
        if owned.dispatch_closed {
            return Err(ReceiverStartReason::Stopped.into());
        }
        // Source dispatch may have extended the pending lease. Retain the
        // exact lease used by attachment/publication before readers can run.
        owned.owner = Some(attachment.owner.clone());
        owned.source = Some(attachment.clone());
        owned.start = Some(Ok(projected));
        owned.step = ReceiverStartStep::Published;
    }
    entry.changed.notify_waiters();
    // Published: only now may this session replace the one its player is
    // leaving (make-before-break). A prepared successor waits for the
    // client's commit instead; its predecessor keeps serving until then.
    state
        .sharing
        .receiver_starts
        .supersede_on_publication(&state, &entry);
    // One outstanding status exchange at most. Never wait for the WAN
    // before rechecking the login and renewing the exact local SQL lease.
    let actor = ReceiverStartActor(entry.clone());
    let mut probes = futures_util::stream::FuturesUnordered::new();
    let mut renewal = tokio::time::interval(Duration::from_secs(10));
    renewal.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = entry.stop.cancelled() => return Err(ReceiverStartReason::Stopped.into()),
            () = state.shutdown.cancelled() => return Err(ReceiverStartReason::Stopped.into()),
            // Source readiness can arrive in a retry gap. Keep the same
            // deadline until an accepted Start writer claims that result.
            _ = tokio::time::sleep_until(rejoin_window.unwrap_or_else(tokio::time::Instant::now)), if rejoin_open => {
                rejoin_open = false;
                ReceiverStartActor(entry.clone()).retire_if_abandoned(state.clone());
                continue;
            }
            result = next_renewal(&mut renewal, &mut probes) => result?,
        }
        // An uncommitted successor ends at its deadline on this same tick:
        // the owner returns and the begin wrapper withdraws it.
        if entry.prepared_expired(clock_ms()) {
            return Err(ReceiverStartError::Deadline);
        }
        // A reader observes the old or new exact lease, never SQL's new
        // lease paired with the retained owner's old one during writeback.
        let renewed: Result<(), ReceiverStartError> = async {
            let _lease_observation = entry.lease_observation.lock().await;
            let (_, current_attachment, _) =
                actor.current_delivery_attachment_locked(&state).await?;
            attachment = current_attachment;
            let authority = state
                .store
                .prepare_receiver_session_authority(intent.clone())
                .await
                .map_err(|_| ReceiverStartError::Unknown)?
                .ok_or(ReceiverStartReason::AuthorityAbsent)?;
            attachment.owner.now_ms = clock_ms();
            let new_lease = attachment.owner.now_ms + 30_000;
            let renewal = ReceiverSourceRenewal {
                attachment: attachment.clone(),
                lease_expires_at_ms: new_lease,
            };
            match state
                .store
                .renew_receiver_source_session(&authority, &renewal)
                .await
            {
                Ok(ReceiverSourceWrite::Refused) => {
                    return Err(ReceiverStartReason::WriteRefused.into())
                }
                Ok(_) => {}
                // The answer was lost, not necessarily the write: adopt the new
                // lease if the route now carries it for this exact owner.
                Err(_) => {
                    let mut committed = attachment.owner.clone();
                    committed.lease_expires_at_ms = new_lease;
                    let adopted = state
                        .store
                        .receiver_source_binding(&authority, &committed)
                        .await
                        .ok()
                        .flatten()
                        .is_some();
                    if !adopted {
                        entry.state.lock().expect("receiver owner").pending_lease = Some(new_lease);
                        return Err(ReceiverStartError::Unknown);
                    }
                }
            }
            attachment.owner.lease_expires_at_ms = new_lease;
            let mut owned = entry.state.lock().expect("receiver owner");
            owned.owner = Some(attachment.owner.clone());
            owned.source = Some(attachment.clone());
            owned.pending_lease = None;
            Ok(())
        }
        .await;
        renewal_decision(
            renewed,
            attachment.owner.lease_expires_at_ms,
            clock_ms(),
            &entry.contact,
        )?;
        if probes.is_empty() {
            probes.push(Box::pin(
                actor.current_source_status_owned(&state, connection_lifetime.clone()),
            ));
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReceiverProgressBeat {
    pub(crate) session_id: String,
    pub(crate) sequence: i64,
    pub(crate) position_ms: i64,
    pub(crate) duration_ms: Option<i64>,
    pub(crate) watched: bool,
}
impl ReceiverProgressBeat {
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self, ReceiverStartError> {
        if bytes.is_empty() || bytes.len() > 1024 {
            return Err(ReceiverStartError::Unavailable);
        }
        let beat: Self =
            serde_json::from_slice(bytes).map_err(|_| ReceiverStartError::Unavailable)?;
        let session =
            Uuid::parse_str(&beat.session_id).map_err(|_| ReceiverStartError::Unavailable)?;
        const MAX_SAFE: i64 = 9_007_199_254_740_991;
        if session.is_nil()
            || session.to_string() != beat.session_id
            || !(0..=MAX_SAFE).contains(&beat.sequence)
            || !(0..=MAX_SAFE).contains(&beat.position_ms)
            || beat
                .duration_ms
                .is_some_and(|n| !(0..=MAX_SAFE).contains(&n))
        {
            return Err(ReceiverStartError::Unavailable);
        }
        Ok(beat)
    }
}
/// Typed receiver dispatch precedes the Local HLS handlers. A durable remote
/// recipe cannot recreate the physical actor or authorize a Local producer.
pub(crate) async fn receiver_media(
    axum::extract::State(state): axum::extract::State<AppState>,
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    // This layer sits on the router nested at /api/v1, which strips the
    // prefix from the request URI; the public path is the original one.
    let original = request
        .extensions()
        .get::<axum::extract::OriginalUri>()
        .map_or_else(
            || request.uri().path().to_owned(),
            |uri| uri.path().to_owned(),
        );
    let Some(path) = original.strip_prefix("/api/v1/hls/") else {
        return next.run(request).await;
    };
    let (session, suffix) = path.split_once('/').unwrap_or((path, ""));
    let Ok(session_id) = Uuid::parse_str(session) else {
        return next.run(request).await;
    };
    if session_id.to_string() != session {
        return next.run(request).await;
    }
    if !suffix.is_empty() {
        let cap = if matches!(suffix, "control" | "status") {
            budget::CONTROL
        } else {
            budget::MEDIA
        };
        let clock = Budget::viewer(request.headers(), request.extensions(), cap);
        request.extensions_mut().insert(clock);
    }
    // The same pieces `hls::segment` marks, answered here for a shared title.
    let piece = [".m4s", ".mp4", ".ts"]
        .iter()
        .any(|kind| suffix.ends_with(kind))
        .then(|| suffix.rsplit('/').next().unwrap_or(suffix));
    let marked = |response| match piece {
        Some(object) => super::slow_delivery::mark(response, session, object),
        None => response,
    };
    let Some(actor) = state.sharing.receiver_starts.by_session(session_id) else {
        let lookup = crate::media_sessions::read_media_session_route(
            &*state.store,
            crate::media_sessions::RouteReadSite::Verdict,
            session,
        );
        return match nonowner_head(&state, session_id, suffix, request, lookup).await {
            Ok(local) => next.run(local).await,
            Err(response) => marked(response),
        };
    };
    let clock = request.extensions().get::<Budget>().copied();
    let head = receiver_media_actor(state, actor, suffix, request);
    marked(match clock {
        Some(clock) => clock.receiver_head(head).await,
        None => head.await, // DELETE keeps its existing settlement contract.
    })
}
/// Discovery and relay share the viewer clock. Return the request for
/// ordinary local playback so the downstream handler runs outside it.
async fn nonowner_head<E>(
    state: &AppState,
    session_id: Uuid,
    suffix: &str,
    mut request: axum::extract::Request,
    lookup: impl std::future::Future<Output = Result<Option<plurx_core::domain::MediaSessionRoute>, E>>,
) -> Result<axum::extract::Request, axum::response::Response> {
    use axum::{
        http::{Method, StatusCode},
        response::IntoResponse,
    };
    let clock = request.extensions().get::<Budget>().copied();
    let resolve = async {
        if suffix == "control"
            && request.method() == Method::POST
            && request.uri().query().is_none()
            && state
                .sharing
                .receiver_starts
                .settled_acknowledgement_replies(session_id)
        {
            // The commit that retired this session may have lost its answer.
            let (parts, body) = request.into_parts();
            let Ok(bytes) = axum::body::to_bytes(body, 64 * 1024).await else {
                return Err(control::invalid_control_body());
            };
            if let Some(replay) = control::settled_acknowledgement_replay(
                &state.sharing.receiver_starts,
                session_id,
                &bytes,
            ) {
                return Err(replay);
            }
            request = axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes));
        }
        if suffix.is_empty()
            && request.method() == Method::DELETE
            && request.uri().query().is_none()
            && state.sharing.receiver_starts.confirmed_end(session_id)
        {
            return Err(StatusCode::NO_CONTENT.into_response());
        }
        match lookup.await {
            Ok(Some(route)) => {
                // Only the explicit remote discriminant is inspected here;
                // neither a row nor its recipe creates a playback authority.
                let remote = serde_json::from_str::<serde_json::Value>(&route.recipe_json)
                    .ok()
                    .is_some_and(|value| {
                        value.get("kind").and_then(|kind| kind.as_str()) == Some("remote_source")
                    });
                if remote {
                    return Err(forwarding::relay_public(state.clone(), route, request).await);
                }
            }
            Err(_) => return Err(StatusCode::SERVICE_UNAVAILABLE.into_response()),
            Ok(None) => {}
        }
        Ok(request)
    };
    match clock {
        Some(clock) => tokio::select! {
            biased;
            _ = tokio::time::sleep_until(clock.0.into()) => Err(StatusCode::SERVICE_UNAVAILABLE.into_response()),
            result = resolve => result,
        },
        None => resolve.await, // DELETE keeps the full settlement path.
    }
}

/// The Source HLS resource a viewer's public B request names.
///
/// A native HLS element cannot set headers, so the web player carries its
/// login as `?token=` on every playlist URL it fetches (`core/api.js` `tok`),
/// as it does for every Local stream. On this route the B session in the path
/// is the capability and the token authorizes nothing, so B takes at most one
/// and drops it, as the shared asset routes do (`shared_receiver_assets`): it
/// is never parsed as a resource parameter and never crosses to a peer or the
/// Source. Every other key stays the closed Source grammar.
pub(super) fn receiver_hls_resource(
    suffix: &str,
    query: Option<&str>,
) -> Option<plurx_core::sharing_resources::SharingHlsResource> {
    let mut token = false;
    let mut kept = Vec::new();
    // An empty query or pair (`index.m3u8?`, `?&native=1`) is refused, as the
    // Source grammar refuses it, rather than silently normalized away.
    for pair in query.map(|query| query.split('&')).into_iter().flatten() {
        if pair.is_empty() {
            return None;
        }
        if pair.split_once('=').map(|(key, _)| key) == Some("token") {
            if std::mem::replace(&mut token, true) {
                return None;
            }
        } else {
            kept.push(pair);
        }
    }
    let relative = if kept.is_empty() {
        suffix.to_owned()
    } else {
        format!("{suffix}?{}", kept.join("&"))
    };
    plurx_core::sharing_resources::SharingHlsResource::parse(&relative).ok()
}
/// B's answer to a public HLS request it will not relay: a typed 422 and one
/// line naming the step. The line carries the B incarnation, never the B
/// session UUID (the viewer's bearer capability), and only the query's key
/// names, never a value, so the viewer's login token cannot reach a log.
pub(super) fn unsupported_resource(
    incarnation: &str,
    suffix: &str,
    query: Option<&str>,
    stage: &'static str,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let named = |text: &str, extra: &[u8], limit: usize| {
        !text.is_empty()
            && text.len() <= limit
            && text.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || b"_-".contains(&byte) || extra.contains(&byte)
            })
    };
    let keys = query
        .unwrap_or("")
        .split('&')
        .take(16)
        .map(|pair| match pair.split_once('=') {
            Some((key, _)) if named(key, b"", 32) => key,
            _ => "<invalid>",
        })
        .collect::<Vec<_>>()
        .join(",");
    let suffix = if named(suffix, b"./", 96) {
        suffix
    } else {
        "<invalid>"
    };
    tracing::warn!(target: "plurx::sharing", stage, incarnation, suffix, query_keys = %keys, "receiver HLS resource refused");
    super::error::ApiError::typed(
        axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        "sharing_resource_unsupported",
        "This shared playback resource is unavailable",
    )
    .into_response()
}
fn client_resource_range(
    headers: &axum::http::HeaderMap,
    resource: &plurx_core::sharing_resources::SharingHlsResource,
) -> Option<plurxd_app::sharing_client::ResourceRange> {
    use axum::http::header;
    use plurxd_app::sharing_client::ResourceRange;
    // C2 represents a single absolute interval. Ignore conditional, suffix
    // and multipart requests rather than applying an unverified offset.
    if !ResourceRange::allowed(resource)
        || headers.contains_key(header::IF_RANGE)
        || headers.get_all(header::RANGE).iter().count() != 1
    {
        return None;
    }
    let raw = headers.get(header::RANGE)?.to_str().ok()?;
    let (unit, interval) = raw.split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (start, end) = interval.trim().split_once('-')?;
    if !start.bytes().chain(end.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let range = ResourceRange {
        start: start.parse().ok()?,
        end: if end.is_empty() {
            None
        } else {
            Some(end.parse().ok()?)
        },
    };
    range.valid().then_some(range)
}

pub(super) async fn receiver_media_actor(
    state: AppState,
    actor: ReceiverStartActor,
    suffix: &str,
    request: axum::extract::Request,
) -> axum::response::Response {
    use axum::{
        http::{Method, StatusCode},
        response::IntoResponse,
    };
    use futures_util::StreamExt;
    let deadline = request
        .extensions()
        .get::<forwarding::ReceiverForwardContext>()
        .map(|context| context.deadline)
        .or_else(|| request.extensions().get::<Budget>().map(|clock| clock.0))
        .unwrap_or_else(|| {
            Budget::viewer(request.headers(), request.extensions(), budget::MEDIA).0
        });
    let session_id = actor
        .0
        .state
        .lock()
        .expect("receiver owner")
        .owner
        .as_ref()
        .map(|owner| owner.session_id);
    let Some(session_id) = session_id else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    // A direct session is retired here like any session, but it has no HLS
    // playlist, segment, status or control to relay.
    if actor.0.direct
        && !(suffix.is_empty()
            && request.method() == Method::DELETE
            && request.uri().query().is_none())
    {
        return super::error::ApiError::typed(
            StatusCode::UNPROCESSABLE_ENTITY,
            "sharing_resource_unsupported",
            "This shared playback is direct play",
        )
        .into_response();
    }
    if suffix.is_empty() && request.method() == Method::DELETE && request.uri().query().is_none() {
        let forwarded = request
            .extensions()
            .get::<forwarding::ReceiverForwardContext>()
            .is_some()
            || request
                .extensions()
                .get::<crate::SharingConnectionCancellation>()
                .is_some_and(|connection| {
                    state.sharing.accepted_drivers.connection_owes_principal(
                        connection,
                        "receiver",
                        actor.0.intent.recipe.source_request_id,
                    )
                });
        actor.begin_retirement(
            Arc::new(state),
            plurx_core::sharing_receiver_retirement::ReceiverRetirementReason::Deleted,
        );
        // This response may itself keep an already registered outer H2 driver
        // alive. Finish the stream now; the retained retirement owner closes
        // real custody and an exact retry can return confirmation afterward.
        if forwarded {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        return match actor.wait_confirmed_end(session_id).await {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        };
    }
    if request.uri().query().is_none() && matches!(suffix, "status" | "control") {
        let Some(connection) = request
            .extensions()
            .get::<crate::SharingConnectionCancellation>()
            .cloned()
        else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let forwarded = request
            .extensions()
            .get::<forwarding::ReceiverForwardContext>()
            .is_some();
        let method = request.method().clone();
        let control_body = if suffix == "control" && method == Method::POST {
            let Ok(bytes) = axum::body::to_bytes(request.into_body(), 64 * 1024).await else {
                return control::invalid_control_body();
            };
            // A lost acknowledgement answer replays exactly, even after the
            // commit it carried retired this session.
            if let Some(replay) = control::acknowledgement_replay(&actor, &bytes) {
                return replay;
            }
            Some(bytes)
        } else {
            None
        };
        if actor.current_delivery_attachment(&state).await.is_err() {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        let state = Arc::new(state);
        return match (suffix, &method, control_body) {
            ("status", &Method::GET, _) => {
                control::receiver_status(actor, state, &connection, deadline).await
            }
            ("control", &Method::POST, Some(bytes)) => {
                control::receiver_control(actor, state, &connection, bytes, forwarded, deadline)
                    .await
            }
            _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
        };
    }
    if request.method() != Method::GET {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "shared playback operation unavailable",
        )
            .into_response();
    }
    let Some(resource) = receiver_hls_resource(suffix, request.uri().query()) else {
        return unsupported_resource(
            &actor.0.intent.recipe.source_request_id.to_string(),
            suffix,
            request.uri().query(),
            "resource_grammar",
        );
    };
    let Some(connection) = request
        .extensions()
        .get::<crate::SharingConnectionCancellation>()
        .cloned()
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    // Authorize before registering a writer, then again after Source IO.
    if actor.current_delivery_attachment(&state).await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let state = Arc::new(state);
    let guard = match actor
        .retain_delivery_connection(state.clone(), &connection, deadline)
        .await
    {
        Ok(guard) => guard,
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let relay_started = tokio::time::Instant::now();
    let range = request
        .headers()
        .get(axum::http::header::RANGE)
        .and_then(|value| value.to_str().ok())
        .map(relay_log::bounded_range);
    let requested = client_resource_range(request.headers(), &resource);
    let (opened, supports_range) = match actor
        .open_source_resource(&state, &resource, requested, deadline)
        .await
        .inspect_err(|error| {
            relay_log::refused(suffix, range.as_deref(), relay_started.elapsed(), error);
        }) {
        Ok(opened) => opened,
        Err(ReceiverStartError::Capacity) => return resource_busy_response(1).into_response(),
        // Neither ends the session: the owner and the connection monitors
        // decide that through the lease and the outage grace.
        Err(ReceiverStartError::PeerUnavailable) => return retry_response(LiveRetry::RECONNECTING),
        Err(ReceiverStartError::LiveRetry(retry)) => return retry_response(retry),
        Err(ReceiverStartError::LiveTerminal(_)) => return actor.source_ended(state),
        Err(ReceiverStartError::Unknown | ReceiverStartError::Ending) => {
            return StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
        Err(ReceiverStartError::ResourceBusy { retry_after_secs }) => {
            return resource_busy_response(retry_after_secs).into_response();
        }
        Err(ReceiverStartError::Unsupported) => {
            return unsupported_resource(
                &actor.0.intent.recipe.source_request_id.to_string(),
                suffix,
                request.uri().query(),
                "resource_unsupported",
            );
        }
        // Local authority failure, or the legacy peer refusal classification.
        Err(ReceiverStartError::Refused(_)) => {
            actor.begin_retirement(
                state,
                plurx_core::sharing_receiver_retirement::ReceiverRetirementReason::Revoked,
            );
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        Err(_) => return retry_response(LiveRetry::RECONNECTING),
    };
    let contact = actor.0.contact.clone();
    let opened = if supports_range {
        opened.with_resume(move |range| {
            let actor = actor.clone();
            let state = state.clone();
            let resource = resource.clone();
            async move {
                actor
                    // A reopen follows an already delivered head. Bound its
                    // new request within the body idle window.
                    .open_source_resource(
                        &state,
                        &resource,
                        Some(range),
                        Instant::now() + budget::MEDIA,
                    )
                    .await
                    .map(|(opened, _)| opened)
            }
        })
    } else {
        opened
    };
    let status = if opened.subtitle_absent {
        StatusCode::NO_CONTENT
    } else {
        opened
            .content_range
            .map_or(StatusCode::OK, |range| range.status())
    };
    let subtitle_complete = opened.subtitle_complete;
    let mut relayed =
        relay_log::Relayed::new(suffix, range, status.as_u16(), opened.length, relay_started);
    let stream = opened.body.into_data_stream().map(move |frame| {
        if frame.as_ref().is_ok_and(|bytes| !bytes.is_empty()) {
            contact.session_progress();
        }
        let _writer_ownership = &guard;
        relayed.frame(&frame);
        frame
    });
    let mut builder = axum::http::Response::builder()
        .status(status)
        .header(axum::http::header::CONTENT_TYPE, opened.mime)
        .header(axum::http::header::CONTENT_LENGTH, opened.length)
        .header(axum::http::header::CACHE_CONTROL, "no-store");
    if supports_range {
        builder = builder.header(axum::http::header::ACCEPT_RANGES, "bytes");
    }
    if let Some(content_range) = opened.content_range {
        builder = builder.header(axum::http::header::CONTENT_RANGE, content_range.header());
    }
    if let Some(complete) = subtitle_complete {
        builder = builder.header(
            "x-plurx-subtitle-complete",
            if complete { "true" } else { "false" },
        );
    }
    if let Some(etag) = opened.etag {
        builder = builder.header(axum::http::header::ETAG, etag);
    }
    builder
        .body(axum::body::Body::from_stream(stream))
        .expect("validated Source resource headers")
}

#[cfg(test)]
pub(crate) struct PausedActualReceiverActor<'a> {
    registry: &'a ReceiverStartRegistry,
    entry: Option<Arc<ReceiverStartInner>>,
    position: usize,
}
#[cfg(test)]
impl Drop for PausedActualReceiverActor<'_> {
    fn drop(&mut self) {
        let Some(entry) = self.entry.take() else {
            return;
        };
        let mut entries = self
            .registry
            .entries
            .lock()
            .expect("fixture actual registry");
        assert!(
            !entries
                .iter()
                .any(|other| other.intent.user_id == entry.intent.user_id
                    && other.request_id == entry.request_id),
            "fixture cannot replace an actual retained invocation while its registry entry is paused"
        );
        let position = self.position.min(entries.len());
        entries.insert(position, entry);
    }
}
#[cfg(test)]
impl ReceiverStartRegistry {
    /// Temporarily remove only the actual retained Arc, keeping its physical
    /// owner alive in the guard. Restoration never reads or adopts SQL facts.
    pub(crate) fn pause_actual_actor_for_fixture(
        &self,
        session: Uuid,
    ) -> Option<PausedActualReceiverActor<'_>> {
        let mut entries = self.entries.lock().expect("fixture actual registry");
        let position = entries.iter().position(|entry| {
            let owned = entry.state.lock().expect("fixture actual owner");
            !owned.retirement_started
                && matches!(owned.start, Some(Ok(_)))
                && owned
                    .owner
                    .as_ref()
                    .is_some_and(|owner| owner.session_id == session)
        })?;
        let entry = entries.remove(position);
        Some(PausedActualReceiverActor {
            registry: self,
            entry: Some(entry),
            position,
        })
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    #[tokio::test]
    async fn channel_nonowner_deadline_covers_discovery_and_partial_control() {
        use axum::{
            body::{Body, Bytes},
            http::{Request, StatusCode},
        };
        use plurx_core::domain::MediaSessionRoute;
        let state = crate::http::source_actor_test_state();
        let id = Uuid::new_v4();
        let request = |method: &str, suffix: &str, body: Body| {
            let mut request = Request::builder()
                .method(method)
                .uri(format!("/api/v1/hls/{id}/{suffix}"))
                .header("x-plurx-budget-ms", "500")
                .body(body)
                .expect("viewer request");
            if !suffix.is_empty() {
                let clock =
                    Budget::viewer(request.headers(), request.extensions(), budget::CONTROL);
                request.extensions_mut().insert(clock);
            }
            request
        };
        let segment = || request("GET", "seg00001.m4s", Body::empty());
        let parked = nonowner_head(
            &state,
            id,
            "seg00001.m4s",
            segment(),
            std::future::pending::<Result<_, ()>>(),
        );
        let response = tokio::time::timeout(Duration::from_secs(1), parked)
            .await
            .expect("blocked route bounded")
            .expect_err("route expired");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);

        let route = MediaSessionRoute {
            recovery_epoch: String::new(),
            incarnation_id: Uuid::new_v4().to_string(),
            session_id: id.to_string(),
            principal: PlaybackPrincipal::LocalUser { user_id: 7 },
            playback_id: "relay".into(),
            request_fingerprint: "a".repeat(64),
            owner_node_id: "other".into(),
            owner_epoch: 1,
            lease_expires_at_ms: 10_000,
            state: "active".into(),
            terminal_reason: None,
            publication_ready_at_ms: 0,
            recipe_json: r#"{"kind":"remote_source"}"#.into(),
            response_json: "{}".into(),
            produced_playable_through_ms: 0,
            fetched_through_ms: 0,
            media_origin_ms: 0,
            media_sequence: 0,
            discontinuity_sequence: 0,
            updated_at_ms: 1,
            drain_deadline_ms: None,
        };
        use futures_util::StreamExt;
        let chunks =
            futures_util::stream::iter([Ok::<_, std::io::Error>(Bytes::from_static(b"{"))])
                .chain(futures_util::stream::pending());
        let control = request("POST", "control", Body::from_stream(chunks));
        let deadline = control.extensions().get::<Budget>().expect("clock").0;
        let partial = nonowner_head(&state, id, "control", control, async {
            Ok::<_, ()>(Some(route))
        });
        let response = tokio::time::timeout(Duration::from_secs(1), partial)
            .await
            .expect("blocked control bounded")
            .expect_err("control expired");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(Instant::now() >= deadline);
        for (suffix, local) in [
            ("seg00001.m4s", segment()),
            ("", request("DELETE", "", Body::empty())),
        ] {
            assert!(
                nonowner_head(&state, id, suffix, local, async { Ok::<_, ()>(None) })
                    .await
                    .is_ok()
            );
        }
    }

    /// Safari's native HLS element cannot set headers, so the web player
    /// carries its login as `?token=` on every playlist URL it fetches
    /// (`core/api.js` `tok`, `player.js` `nativeHlsResourceUrl`). A shared
    /// Dolby Vision or HDR copy is played natively from `master.m3u8`, so B
    /// must take exactly those URLs, and the token must never reach a peer.
    #[test]
    fn native_hls_readiness_urls_name_the_source_resource_without_the_login_token() {
        use plurx_core::sharing_resources::SharingHlsResourceKind;
        let master = super::receiver_hls_resource("master.m3u8", Some("token=b%2Fsecret"))
            .expect("the native readiness master");
        assert_eq!(master.kind(), SharingHlsResourceKind::Master);
        assert_eq!(master.as_str(), "master.m3u8");
        let index = super::receiver_hls_resource("index.m3u8", Some("subtitle=2&token=secret"))
            .expect("the master's media playlist");
        assert_eq!(index.kind(), SharingHlsResourceKind::Index);
        assert_eq!(index.as_str(), "index.m3u8?subtitle=2");
        assert!(!index.as_str().contains("token"));
        // One login token at most; every other key stays closed.
        assert!(super::receiver_hls_resource("master.m3u8", Some("token=a&token=b")).is_none());
        assert!(super::receiver_hls_resource("master.m3u8", Some("session=a")).is_none());
        assert!(super::receiver_hls_resource("seg1.m4s", Some("token=a")).is_some());
        // An empty query or pair is refused, exactly as the Source refuses it.
        for query in ["", "&native=1", "native=1&&token=a", "token=a&"] {
            assert!(
                super::receiver_hls_resource("index.m3u8", Some(query)).is_none(),
                "{query:?}"
            );
        }
        assert_eq!(
            super::receiver_hls_resource("index.m3u8", None)
                .expect("plain index")
                .as_str(),
            "index.m3u8"
        );
    }
    /// A request B will not relay is answered with a typed refusal the web
    /// player can name, not a bare status.
    #[tokio::test]
    async fn unrelayed_hls_resource_answers_a_typed_refusal() {
        let response = super::unsupported_resource(
            "00000000-0000-4000-8000-000000000000",
            "master.m3u8",
            Some("token=secret&url=x"),
            "resource_grammar",
        );
        assert_eq!(
            response.status(),
            axum::http::StatusCode::UNPROCESSABLE_ENTITY
        );
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .expect("bounded refusal");
        let body: serde_json::Value = serde_json::from_slice(&bytes).expect("typed refusal");
        assert_eq!(body["code"], "sharing_resource_unsupported");
        assert!(!String::from_utf8_lossy(&bytes).contains("secret"));
    }
    use plurx_core::{
        sharing::SourceId,
        sharing_catalogue::SharedReference,
        sharing_catalogue_details::FileRevision,
        sharing_receiver_sessions::{ReceiverProducerKind, RemoteSourceRecipe},
        store::sharing_catalogue::ReceiverCatalogueScope,
    };
    #[tokio::test(start_paused = true)]
    async fn shared_twenty_second_outage_recovers_and_media_renews_contact() {
        let contact = Contact::default();
        contact.session_progress();
        let mut renewal = tokio::time::interval(Duration::from_secs(10));
        renewal.tick().await;
        let mut probes = futures_util::stream::FuturesUnordered::new();
        let began = tokio::time::Instant::now();
        // Two missed status exchanges. The second extends across a local
        // renewal, so a serial WAN-then-SQL loop would miss this tick.
        for (tick, wait) in [(10, 1), (20, 15)] {
            probes.push(Box::pin(async move {
                tokio::time::sleep(Duration::from_secs(wait)).await;
                Err::<(), _>(ReceiverStartError::PeerUnavailable)
            }));
            next_renewal(&mut renewal, &mut probes).await.unwrap();
            assert_eq!(began.elapsed().as_secs(), tick);
            let now = (tick * 1000) as i64;
            renewal_decision(Ok(()), now + 30_000, now, &contact).unwrap();
        }
        // Media at 20 s outlives the original contact's whole grace even
        // with no intervening status reply.
        contact.session_progress();
        tokio::time::advance(Duration::from_secs(41)).await;
        renewal_decision(Ok(()), 91_000, 61_000, &contact).unwrap();
        tokio::time::advance(Duration::from_secs(19)).await;
        assert_eq!(
            renewal_decision(Ok(()), 110_000, 80_000, &contact),
            Err(ReceiverStartError::PeerUnavailable)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn shared_error_replies_do_not_extend_the_source_lease() {
        let contact = Contact::default();
        contact.session_progress();
        let start = contact.last_progress_at();
        for tick in 1..=6 {
            tokio::time::advance(Duration::from_secs(10)).await;
            // The authenticated 503 reaches the Receiver on every tick,
            // but the Source store never confirms a live session again.
            contact.received();
            assert_eq!(
                contact.last_authenticated_at(),
                Some(tokio::time::Instant::now())
            );
            assert_eq!(contact.last_progress_at(), start);
            let now = tick * 10_000;
            let decision = renewal_decision(Ok(()), now + 30_000, now, &contact);
            if tick < 6 {
                decision.unwrap();
            } else {
                assert_eq!(decision, Err(ReceiverStartError::PeerUnavailable));
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn shared_revocation_during_outage_has_no_grace() {
        let contact = Contact::default();
        contact.session_progress();
        let mut renewal = tokio::time::interval(Duration::from_secs(10));
        renewal.tick().await;
        let mut probes = futures_util::stream::FuturesUnordered::new();
        probes.push(std::future::pending::<Result<(), ReceiverStartError>>());
        next_renewal(&mut renewal, &mut probes).await.unwrap();
        let revoked = ReceiverStartError::Refused(ReceiverStartReason::AuthorityAbsent);
        assert_eq!(
            renewal_decision(Err(revoked), 30_000, 10_000, &contact),
            Err(revoked)
        );
        assert_eq!(
            renewal_decision(Err(ReceiverStartError::Unknown), 20_000, 10_000, &contact),
            Err(ReceiverStartError::Unknown)
        );
        let terminal =
            ReceiverStartError::LiveTerminal(crate::sharing_client::persistence::Terminal::Revoked);
        let mut probes = futures_util::stream::FuturesUnordered::new();
        probes.push(std::future::ready(Err::<(), _>(terminal)));
        let before = tokio::time::Instant::now();
        assert_eq!(next_renewal(&mut renewal, &mut probes).await, Err(terminal));
        assert!(before.elapsed().is_zero());
    }

    #[test]
    fn shared_review_receiver_uses_last_negotiation_only_for_acquisition() {
        use axum::http::StatusCode;
        use plurx_core::sharing_resources::SharingHlsResource;
        use plurxd_app::sharing_client::{PeerError, ResourceFailure};
        let registry = ReceiverStartRegistry::default();
        let request = intent("attempt");
        let (entry, _) = registry
            .register(
                request.clone(),
                "attempt".into(),
                "player",
                &wrapper(&request),
            )
            .unwrap();
        let owner = ReceiverStartActor(entry);
        let media = SharingHlsResource::parse("seg00001.m4s").unwrap();
        let subtitle = SharingHlsResource::parse("subs/2/seg00000.vtt").unwrap();
        for negotiated in [true, false] {
            owner
                .0
                .persistence
                .store(!negotiated, std::sync::atomic::Ordering::Relaxed);
            let classify = |resource: &SharingHlsResource, status| {
                owner.resource_failure(
                    resource.kind(),
                    ResourceFailure::Response {
                        negotiated,
                        error: PeerError::Rejected(status),
                    },
                )
            };
            let refused = StatusCode::SERVICE_UNAVAILABLE;
            let unsupported = StatusCode::UNPROCESSABLE_ENTITY;
            assert_eq!(
                classify(&media, refused),
                live_failure(negotiated, PeerError::Rejected(refused))
            );
            assert_eq!(
                owner.resource_failure(
                    media.kind(),
                    ResourceFailure::Acquisition(PeerError::Rejected(refused))
                ),
                live_failure(!negotiated, PeerError::Rejected(refused))
            );
            assert_eq!(
                classify(&subtitle, unsupported),
                ReceiverStartError::Unsupported
            );
            assert_eq!(
                classify(&media, unsupported),
                if negotiated {
                    ReceiverStartError::Unsupported
                } else {
                    peer_failure(PeerError::Rejected(unsupported))
                }
            );
        }
    }

    #[tokio::test]
    async fn shared_live_retry_and_cut_playlist_preserve_session() {
        use crate::sharing_client::PeerError;
        for error in [
            PeerError::InvalidResponse,
            PeerError::Unavailable,
            PeerError::Rejected(axum::http::StatusCode::BAD_GATEWAY),
        ] {
            assert_eq!(
                live_failure(true, error),
                ReceiverStartError::PeerUnavailable
            );
        }
        assert!(matches!(
            live_failure(false, PeerError::InvalidResponse),
            ReceiverStartError::Refused(_)
        ));
        let cases = crate::sharing_protocol_fixture::fixture();
        for (key, pending) in [("client", false), ("pending", true)] {
            let expected = &cases["answer_persistence_v1"][key];
            let response = retry_response(LiveRetry {
                pending,
                retry_after_ms: 1000,
            });
            assert_eq!(expected["status"], response.status().as_u16());
            assert_eq!(
                response.headers()["retry-after"],
                expected["retry_after"].as_str().unwrap()
            );
            let bytes = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
                expected["body"]
            );
        }
    }

    pub(super) fn intent(request: &str) -> ReceiverSessionIntent {
        let reference = SharedReference {
            import_id: Uuid::new_v4(),
            server_id: Uuid::new_v4(),
            catalogue_epoch: Uuid::new_v4(),
            library_id: SourceId::parse("0").expect("library"),
            item_id: SourceId::parse("9007199254740993").expect("item"),
        };
        ReceiverSessionIntent {
            scope: ReceiverCatalogueScope {
                import_id: reference.import_id,
                source_server_id: reference.server_id,
                catalogue_epoch: reference.catalogue_epoch,
                lifecycle_generation: 1,
                assignment_generation: 1,
                endpoint_generation: 1,
                claim_id: Uuid::new_v4(),
                remote_grant_id: Uuid::new_v4(),
                libraries: vec![reference.library_id.clone()],
            },
            user_id: 1,
            login_hash: "a".repeat(64),
            source_position_ms: 0,
            recipe: RemoteSourceRecipe {
                kind: ReceiverProducerKind::RemoteSource,
                version: 1,
                reference,
                lifecycle_generation: 1,
                file_id: SourceId::parse("0").expect("file"),
                file_revision: FileRevision::parse(&"b".repeat(64)).expect("revision"),
                source_request_id: Uuid::new_v4(),
                parent_login_hash: "a".repeat(64),
                request_json: serde_json::to_string(&serde_json::json!({
                    "playback_id":"player", "request_id":request, "start":30.5, "copy":true,
                }))
                .expect("complete retained fixture recipe"),
            },
        }
    }
    pub(super) fn wrapper(intent: &ReceiverSessionIntent) -> String {
        let recipe = &intent.recipe;
        let target = super::super::hls::SourcePlaybackTarget {
            server_id: recipe.reference.server_id,
            catalogue_epoch: recipe.reference.catalogue_epoch,
            library_id: recipe.reference.library_id.clone(),
            item_id: recipe.reference.item_id.clone(),
            file_id: recipe.file_id.clone(),
            revision: recipe.file_revision.clone(),
        };
        let mut session: serde_json::Value =
            serde_json::from_str(&recipe.request_json).expect("recipe");
        session["request_id"] = recipe.source_request_id.to_string().into();
        session["playback_id"] = crate::sharing::receiver_playback_id(recipe).into();
        serde_json::to_string(&serde_json::json!({"reference":target,"session":session}))
            .expect("wrapper")
    }
    #[test]
    fn sharing_receiver_initial_start_refuses_controls_before_registration() {
        let registry = ReceiverStartRegistry::default();
        for (field, value) in [
            ("previous_session_id", serde_json::json!(Uuid::new_v4())),
            ("control_sequence", serde_json::json!(1)),
            ("reopen_reason", serde_json::json!("stall")),
            ("intent", serde_json::json!({"version":1})),
        ] {
            let mut requested = intent("attempt");
            let mut original: serde_json::Value =
                serde_json::from_str(&requested.recipe.request_json).expect("original request");
            original[field] = value;
            requested.recipe.request_json = original.to_string();
            assert!(
                matches!(
                    registry.register(
                        requested.clone(),
                        "attempt".into(),
                        "player",
                        &wrapper(&requested)
                    ),
                    Err(ReceiverStartError::Unsupported)
                ),
                "{field}"
            );
            assert!(registry.entries.lock().expect("registry").is_empty());
        }
        let mut requested = intent("attempt");
        let mut original: serde_json::Value =
            serde_json::from_str(&requested.recipe.request_json).expect("original request");
        for field in [
            "previous_session_id",
            "control_sequence",
            "reopen_reason",
            "intent",
        ] {
            original[field] = serde_json::Value::Null;
        }
        requested.recipe.request_json = original.to_string();
        assert!(registry
            .register(
                requested.clone(),
                "attempt".into(),
                "player",
                &wrapper(&requested)
            )
            .is_ok());
    }
    #[tokio::test]
    async fn sharing_receiver_failed_preclaim_owner_joins_before_inert_slot_retirement() {
        let registry = ReceiverStartRegistry::default();
        let request = intent("attempt");
        let state = Arc::new(crate::http::source_actor_test_state());
        let actor = registry
            .begin(
                state.clone(),
                request.clone(),
                "attempt".into(),
                "player".into(),
                wrapper(&request),
                None,
            )
            .expect("owned attempt");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let changed = actor.0.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if actor.0.state.lock().expect("owner").retired {
                    break;
                }
                changed.await;
            }
        })
        .await
        .expect("actual owned error and join");
        {
            let owned = actor.0.state.lock().expect("owner");
            assert!(matches!(owned.claim, ReceiverClaimStage::NotAttempted));
            assert!(
                owned.dispatch_closed
                    && owned.dispatched.is_none()
                    && owned.planned_activation.is_none()
            );
        }
        assert!(actor.0.start_task.lock().expect("Start handle").is_none());
        assert!(state
            .store
            .media_session_route_by_incarnation(&request.recipe.source_request_id.to_string())
            .await
            .expect("actual route read")
            .is_none());
        assert!(matches!(
            registry.register(
                request.clone(),
                "attempt".into(),
                "player",
                &wrapper(&request)
            ),
            Err(ReceiverStartError::Refused(
                ReceiverStartReason::RequestSettled
            ))
        ));
    }
    #[tokio::test(start_paused = true)]
    async fn sharing_receiver_end_never_acknowledges_retired_metadata_without_physical_receipt() {
        let registry = ReceiverStartRegistry::default();
        let request = intent("attempt");
        let (entry, _) = registry
            .register(
                request.clone(),
                "attempt".into(),
                "player",
                &wrapper(&request),
            )
            .expect("owned attempt");
        entry.state.lock().expect("owner").retired = true;
        let actor = ReceiverStartActor(entry);
        let unknown = Uuid::new_v4();
        assert!(!registry.confirmed_end(unknown));
        assert!(matches!(
            actor.wait_confirmed_end(unknown).await,
            Err(ReceiverStartError::Unresolved)
        ));
        // Pruning into a non-authorizing retry tombstone still creates no
        // physical completion receipt and cannot produce an End204.
        assert!(matches!(
            registry.register(
                request.clone(),
                "attempt".into(),
                "player",
                &wrapper(&request)
            ),
            Err(ReceiverStartError::Refused(
                ReceiverStartReason::RequestSettled
            ))
        ));
        assert!(!registry.confirmed_end(unknown));
    }
    #[test]
    fn sharing_receiver_progress_wire_rejects_foreign_fields_duplicates_and_unsafe_numbers() {
        let session = Uuid::new_v4();
        let value = serde_json::json!({"session_id":session,"sequence":9,"position_ms":42,"duration_ms":null,"watched":false});
        assert!(ReceiverProgressBeat::parse(value.to_string().as_bytes()).is_ok());
        for field in ["sequence", "position_ms", "duration_ms"] {
            for number in [-1, 9_007_199_254_740_992_i64] {
                let mut bad = value.clone();
                bad[field] = number.into();
                assert!(ReceiverProgressBeat::parse(bad.to_string().as_bytes()).is_err());
            }
        }
        let mut bad = value.clone();
        bad["user_id"] = 0.into();
        assert!(ReceiverProgressBeat::parse(bad.to_string().as_bytes()).is_err());
        let duplicate = value.to_string().replacen("{", "{\"sequence\":8,", 1);
        assert!(ReceiverProgressBeat::parse(duplicate.as_bytes()).is_err());
        let mut bad = value.clone();
        bad["session_id"] = Uuid::nil().to_string().into();
        assert!(ReceiverProgressBeat::parse(bad.to_string().as_bytes()).is_err());
        let mut bad = value;
        bad["sequence"] = 1.25.into();
        assert!(ReceiverProgressBeat::parse(bad.to_string().as_bytes()).is_err());
    }
    #[test]
    fn sharing_receiver_registry_exact_retry_retains_original_source_obligation() {
        let registry = ReceiverStartRegistry::default();
        let first = intent("attempt");
        let (entry, created) = registry
            .register(first.clone(), "attempt".into(), "player", &wrapper(&first))
            .expect("first owner");
        assert!(created);
        let mut retry = first.clone();
        retry.recipe.source_request_id = Uuid::new_v4();
        let (joined, created) = registry
            .register(retry.clone(), "attempt".into(), "player", &wrapper(&retry))
            .expect("exact retry");
        assert!(!created);
        assert!(Arc::ptr_eq(&entry, &joined));
        assert_eq!(
            joined.intent.recipe.source_request_id,
            first.recipe.source_request_id
        );
        let mut changed = first.clone();
        changed.recipe.request_json = changed.recipe.request_json.replace("30.5", "31.5");
        assert!(matches!(
            registry.register(
                changed.clone(),
                "attempt".into(),
                "player",
                &wrapper(&changed)
            ),
            Err(ReceiverStartError::Conflict)
        ));
        changed = first.clone();
        changed.login_hash = "c".repeat(64);
        changed.recipe.parent_login_hash = changed.login_hash.clone();
        assert!(matches!(
            registry.register(
                changed.clone(),
                "attempt".into(),
                "player",
                &wrapper(&changed)
            ),
            Err(ReceiverStartError::Conflict)
        ));
        assert!(registry
            .register(
                first.clone(),
                "different-client-key".into(),
                "player",
                &wrapper(&first)
            )
            .is_err());
        assert!(registry
            .register(
                first.clone(),
                "attempt".into(),
                "different-player",
                &wrapper(&first)
            )
            .is_err());
    }
    #[tokio::test]
    async fn sharing_receiver_registry_waiter_timeout_never_releases_unknown_obligation() {
        let registry = ReceiverStartRegistry::default();
        let mut first = None;
        for n in 0..8 {
            let id = format!("attempt-{n}");
            let intent = intent(&id);
            let (entry, _) = registry
                .register(intent.clone(), id, "player", &wrapper(&intent))
                .expect("bounded owner");
            if n == 0 {
                first = Some(entry);
            }
        }
        let entry = first.expect("first owner");
        let actor = ReceiverStartActor(entry.clone());
        assert!(matches!(
            actor.wait_ready(Instant::now(), false).await,
            Err(ReceiverStartError::Deadline)
        ));
        drop(actor);
        entry.state.lock().expect("state").start = Some(Err(ReceiverStartError::Unresolved));
        let ninth = intent("ninth");
        assert!(matches!(
            registry.register(ninth.clone(), "ninth".into(), "player", &wrapper(&ninth)),
            Err(ReceiverStartError::Capacity)
        ));
        assert_eq!(registry.entries.lock().expect("entries").len(), 8);
    }

    /// Avatar 6751 and 3 Body Problem 1421 (2026-11-27): the Source refused
    /// each title with a typed 422, the failed owner stored that refusal and
    /// began the retirement that stops it, and the waiter read the stop first
    /// and told the viewer "could not confirm playback preparation". A stored
    /// result is answered as itself, whether or not the owner is stopping.
    #[tokio::test]
    async fn a_stored_refusal_is_answered_after_the_owner_stops() {
        let registry = ReceiverStartRegistry::default();
        let first = intent("attempt");
        let (entry, _) = registry
            .register(first.clone(), "attempt".into(), "player", &wrapper(&first))
            .expect("owner");
        let actor = ReceiverStartActor(entry.clone());
        let waiting = {
            let actor = actor.clone();
            tokio::spawn(async move {
                actor
                    .wait_ready(Instant::now() + Duration::from_secs(60), false)
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        entry.state.lock().expect("state").start = Some(Err(ReceiverStartError::SourceRefused(
            "hevc_configuration_unsupported",
        )));
        entry.changed.notify_waiters();
        actor.close_dispatch();
        let answered = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("answered at once")
            .expect("waiter");
        assert!(matches!(
            answered,
            Err(ReceiverStartError::SourceRefused(
                "hevc_configuration_unsupported"
            ))
        ));
        assert!(matches!(
            actor.wait_ready(Instant::now(), false).await,
            Err(ReceiverStartError::SourceRefused(
                "hevc_configuration_unsupported"
            ))
        ));
    }

    /// S7 at B: a viewer that sent its start clock is answered with a typed
    /// retry (B's own `startup_timeout`, or the Source's fresh answer passed
    /// through) and the attempt stays live for the same `request_id` to
    /// rejoin; a viewer that sent none keeps today's `Deadline`.
    #[tokio::test]
    async fn sharing_receiver_retryable_waiter_answers_not_yet_and_keeps_the_attempt() {
        use crate::sharing_client::{StartRetry, StartRetryCode};
        let registry = ReceiverStartRegistry::default();
        let first = intent("attempt");
        let (entry, created) = registry
            .register(first.clone(), "attempt".into(), "player", &wrapper(&first))
            .expect("owner");
        assert!(created);
        let actor = ReceiverStartActor(entry.clone());
        let startup_timeout = StartRetry {
            code: StartRetryCode::StartupTimeout,
            retry_after_secs: crate::http::hls::CREATE_STILL_STARTING_RETRY_AFTER_SECS,
        };
        assert!(matches!(
            actor.wait_ready(Instant::now(), true).await,
            Err(ReceiverStartError::NotYet(retry)) if retry == startup_timeout
        ));
        assert!(matches!(
            actor.wait_ready(Instant::now(), false).await,
            Err(ReceiverStartError::Deadline)
        ));
        // A Source answer arriving while a viewer waits reaches it at once.
        let overloaded = StartRetry {
            code: StartRetryCode::Overloaded,
            retry_after_secs: 2,
        };
        let waiting = {
            let actor = actor.clone();
            tokio::spawn(async move {
                actor
                    .wait_ready(Instant::now() + Duration::from_secs(60), true)
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        entry.state.lock().expect("state").source_retry = Some((1, overloaded));
        entry.changed.notify_waiters();
        let answered = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("the Source's answer is passed through, not held to the deadline")
            .expect("waiter");
        assert!(matches!(
            answered,
            Err(ReceiverStartError::NotYet(retry)) if retry == overloaded
        ));
        // An answer already given is never replayed to a later waiter: the
        // owner has re-posted past it.
        assert!(matches!(
            actor.wait_ready(Instant::now() + Duration::from_millis(50), true).await,
            Err(ReceiverStartError::NotYet(retry)) if retry == startup_timeout
        ));
        // A clockless attempt (today's native client) is never abandoned on
        // a dropped waiter: a waiter it drops leaves it running, and the same
        // request still rejoins it.
        assert!(!ReceiverStartActor::abandoned_before_delivery(
            &entry,
            &entry.state.lock().expect("state")
        ));
        drop(actor.join_waiter(Arc::new(crate::http::source_actor_test_state())));
        assert!(!entry.state.lock().expect("state").retirement_started);
        let (joined, created) = registry
            .register(first.clone(), "attempt".into(), "player", &wrapper(&first))
            .expect("exact retry rejoins");
        assert!(!created);
        assert!(Arc::ptr_eq(&entry, &joined));
        assert!(!entry.state.lock().expect("state").retirement_started);
    }

    /// S10 with S7's grace, on a paused clock: a clocked attempt with no
    /// waiter is rejoinable until its fixed rejoin window ends, and abandoned
    /// after it; the window does not move between checks.
    #[tokio::test(start_paused = true)]
    async fn sharing_receiver_clocked_attempt_is_abandoned_only_after_its_fixed_rejoin_window() {
        let registry = ReceiverStartRegistry::default();
        let first = intent("attempt");
        let (entry, _) = registry
            .register(first.clone(), "attempt".into(), "player", &wrapper(&first))
            .expect("owner");
        let window = tokio::time::Instant::now() + Duration::from_secs(5);
        let _ = entry
            .clock
            .set(crate::media_pool::CreateStartupBudget::new(3_000));
        let _ = entry.rejoin_window.set(window);
        let actor = ReceiverStartActor(entry.clone());
        // The waiter a typed "not yet" released leaves no End behind.
        drop(actor.join_waiter(Arc::new(crate::http::source_actor_test_state())));
        assert!(!entry.state.lock().expect("state").retirement_started);
        tokio::time::advance(Duration::from_millis(4_900)).await;
        assert!(!ReceiverStartActor::abandoned_before_delivery(
            &entry,
            &entry.state.lock().expect("state")
        ));
        tokio::time::advance(Duration::from_millis(200)).await;
        assert!(ReceiverStartActor::abandoned_before_delivery(
            &entry,
            &entry.state.lock().expect("state")
        ));
        // A viewer awaiting response admission is not abandoned.
        entry.state.lock().expect("state").waiters = 1;
        assert!(!ReceiverStartActor::abandoned_before_delivery(
            &entry,
            &entry.state.lock().expect("state")
        ));
    }

    fn dispatch() -> DispatchedSource {
        DispatchedSource {
            credential: plurx_core::secrets::Secret::from_cleartext("owned-metadata-fixture"),
            viewer_hash: "a".repeat(64),
            endpoint: plurx_core::sharing::Endpoint {
                ipv4: std::net::Ipv4Addr::new(100, 64, 0, 2),
                ipv6: None,
                ts_fqdn: "source.example.ts.net".into(),
                port: 9443,
                spki_sha256: "b".repeat(64),
            },
        }
    }

    #[tokio::test]
    async fn sharing_receiver_cleanup_closes_dispatch_and_joins_exact_owned_start() {
        let registry = ReceiverStartRegistry::default();
        let intent = intent("attempt");
        let (entry, _) = registry
            .register(
                intent.clone(),
                "attempt".into(),
                "player",
                &wrapper(&intent),
            )
            .expect("registered receiver");
        let actor = ReceiverStartActor(entry.clone());
        let (release, waiting) = tokio::sync::oneshot::channel();
        let owned = entry.clone();
        *entry.start_task.lock().expect("task") = Some(tokio::spawn(async move {
            waiting.await.expect("actual owner release");
            assert!(owned.state.lock().expect("owner").dispatch_closed);
            assert!(owned.retain_dispatch(dispatch()).is_err());
        }));
        actor.close_dispatch();
        assert!(entry.retain_dispatch(dispatch()).is_err());
        let cleanup = tokio::spawn(async move { actor.join_start_for_cleanup().await });
        tokio::task::yield_now().await;
        assert!(
            !cleanup.is_finished(),
            "cleanup cannot bypass the actual Start join"
        );
        release.send(()).expect("release actual Start task");
        let joined = cleanup
            .await
            .expect("cleanup task")
            .expect("joined actual Start");
        assert!(Arc::ptr_eq(&entry, &joined.0));
        assert!(entry.state.lock().expect("owner").dispatched.is_none());
        assert_eq!(registry.entries.lock().expect("registry").len(), 1);
    }

    #[test]
    fn sharing_receiver_cleanup_preserves_sent_obligation_and_refuses_missing_join() {
        let registry = ReceiverStartRegistry::default();
        let intent = intent("attempt");
        let (entry, _) = registry
            .register(
                intent.clone(),
                "attempt".into(),
                "player",
                &wrapper(&intent),
            )
            .expect("registered receiver");
        entry
            .retain_dispatch(dispatch())
            .expect("first dispatch metadata");
        let retained = entry
            .state
            .lock()
            .expect("owner")
            .dispatched
            .clone()
            .expect("sent obligation");
        ReceiverStartActor(entry.clone()).close_dispatch();
        assert!(entry.retain_dispatch(dispatch()).is_err());
        assert!(Arc::ptr_eq(
            &retained,
            entry
                .state
                .lock()
                .expect("owner")
                .dispatched
                .as_ref()
                .expect("retained")
        ));
        assert!(entry.start_task.lock().expect("task").is_none());
        // Absence of a task is unresolved, never a constructed join receipt.
    }

    pub(super) async fn retired_within(actor: &ReceiverStartActor, limit: Duration) -> bool {
        tokio::time::timeout(limit, async {
            loop {
                let changed = actor.0.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if actor.0.state.lock().expect("owner").retired {
                    return;
                }
                changed.await;
            }
        })
        .await
        .is_ok()
    }

    #[tokio::test]
    async fn sharing_receiver_unjoinable_retirement_releases_its_registry_slot() {
        let registry = ReceiverStartRegistry::default();
        let state = Arc::new(crate::http::source_actor_test_state());
        let mut owners = Vec::new();
        for n in 0..8 {
            let id = format!("attempt-{n}");
            let intent = intent(&id);
            let (entry, _) = registry
                .register(intent.clone(), id, "player", &wrapper(&intent))
                .expect("bounded owner");
            owners.push((entry, intent));
        }
        let ninth = intent("ninth");
        assert!(matches!(
            registry.register(ninth.clone(), "ninth".into(), "player", &wrapper(&ninth)),
            Err(ReceiverStartError::Capacity)
        ));
        let mut replacement = intent("replacement");
        replacement.scope = owners[1].1.scope.clone();
        replacement.recipe.reference = owners[1].1.recipe.reference.clone();
        assert!(registry
            .register(
                replacement.clone(),
                "replacement".into(),
                "player",
                &wrapper(&replacement)
            )
            .is_ok());
        for player in ["player", "another-tab"] {
            let mut extra = intent("extra");
            let mut request: serde_json::Value =
                serde_json::from_str(&extra.recipe.request_json).unwrap();
            request["playback_id"] = player.into();
            extra.recipe.request_json = request.to_string();
            extra.scope = owners[1].1.scope.clone();
            extra.recipe.reference = owners[1].1.recipe.reference.clone();
            assert!(matches!(
                registry.register(extra.clone(), "extra".into(), player, &wrapper(&extra)),
                Err(ReceiverStartError::Capacity)
            ));
        }
        // The Start task was cancelled, so no join receipt and therefore no
        // retirement witness can exist. The owner still ends.
        let (entry, first) = owners.swap_remove(0);
        let cancelled = tokio::spawn(std::future::pending::<()>());
        cancelled.abort();
        *entry.start_task.lock().expect("Start handle") = Some(cancelled);
        let actor = ReceiverStartActor(entry.clone());
        actor.begin_retirement(
            state,
            plurx_core::sharing_receiver_retirement::ReceiverRetirementReason::Revoked,
        );
        assert!(
            retired_within(&actor, Duration::from_secs(5)).await,
            "an unjoinable retirement owner ends instead of holding its slot"
        );
        assert!(entry
            .state
            .lock()
            .expect("owner")
            .end_confirmation
            .is_none());
        assert!(registry
            .register(ninth.clone(), "ninth".into(), "player", &wrapper(&ninth))
            .is_ok());
        // The pruned tombstone carries no End receipt and recreates nothing.
        assert!(matches!(
            registry.register(
                first.clone(),
                "attempt-0".into(),
                "player",
                &wrapper(&first)
            ),
            Err(ReceiverStartError::Refused(
                ReceiverStartReason::RequestSettled
            ))
        ));
    }

    #[tokio::test]
    async fn sharing_receiver_refused_pending_retirement_is_terminal_and_frees_its_slot() {
        let registry = ReceiverStartRegistry::default();
        let state = Arc::new(crate::http::source_actor_test_state());
        let request = intent("attempt");
        let (entry, _) = registry
            .register(
                request.clone(),
                "attempt".into(),
                "player",
                &wrapper(&request),
            )
            .expect("owned attempt");
        // An assigned claim whose activation was never planned, joined after
        // its Start task returned without sending Source Start.
        entry.state.lock().expect("owner").claim =
            ReceiverClaimStage::Assigned(state.node_id.clone());
        *entry.start_task.lock().expect("Start handle") = Some(tokio::spawn(async {}));
        let actor = ReceiverStartActor(entry.clone());
        actor.begin_retirement(
            state.clone(),
            plurx_core::sharing_receiver_retirement::ReceiverRetirementReason::Revoked,
        );
        // No claimed row exists, so both exact pending witnesses are Refused.
        // The owner ends before its first 5 s retry instead of resending them.
        assert!(
            retired_within(&actor, Duration::from_secs(4)).await,
            "a refused immutable pending witness is terminal"
        );
        {
            let owned = entry.state.lock().expect("owner");
            assert!(owned.end_confirmation.is_none() && owned.dispatched.is_none());
        }
        assert!(matches!(
            registry.register(
                request.clone(),
                "attempt".into(),
                "player",
                &wrapper(&request)
            ),
            Err(ReceiverStartError::Refused(
                ReceiverStartReason::RequestSettled
            ))
        ));
    }

    pub(super) fn player_intent(request: &str, playback: &str, user: i64) -> ReceiverSessionIntent {
        let mut requested = intent(request);
        requested.user_id = user;
        let mut original: serde_json::Value =
            serde_json::from_str(&requested.recipe.request_json).expect("original request");
        original["playback_id"] = playback.into();
        requested.recipe.request_json = original.to_string();
        requested
    }
    pub(super) fn registered(
        registry: &ReceiverStartRegistry,
        request: &str,
        playback: &str,
        user: i64,
    ) -> Arc<ReceiverStartInner> {
        let intent = player_intent(request, playback, user);
        let (entry, created) = registry
            .register(intent.clone(), request.into(), playback, &wrapper(&intent))
            .expect("owned attempt");
        assert!(created);
        // A joinable, never-claimed attempt: its retirement owner ends at once.
        *entry.start_task.lock().expect("Start handle") = Some(tokio::spawn(async {}));
        entry
    }
    fn publish(entry: &Arc<ReceiverStartInner>) {
        let session = Uuid::new_v4();
        entry.state.lock().expect("owner").start = Some(Ok(ReceiverPublished::Direct(
            crate::http::sharing_direct_wire::SharedDirectStart {
                presentation: "direct".into(),
                session_id: session.to_string(),
                url: format!("/api/v1/shared/imports/x/files/y/direct?session={session}"),
                length: 1,
                mime: "video/mp4".into(),
            },
        )));
    }
    pub(super) fn superseding(entry: &Arc<ReceiverStartInner>) -> bool {
        entry.state.lock().expect("owner").retirement_started
    }

    #[tokio::test]
    async fn sharing_receiver_new_start_supersedes_same_playback_after_publication() {
        let registry = ReceiverStartRegistry::default();
        let state = Arc::new(crate::http::source_actor_test_state());
        let older = registered(&registry, "older", "player", 1);
        let other_player = registered(&registry, "other-player", "other", 1);
        let other_user = registered(&registry, "other-user", "player", 2);
        publish(&older);
        publish(&other_player);
        publish(&other_user);
        let successor = registered(&registry, "successor", "player", 1);
        let newer = registered(&registry, "newer", "player", 1);
        // Each B session is its own Store and Source playback, so the reopen
        // can be activated beside the session it replaces.
        assert_ne!(
            crate::sharing::receiver_playback_id(&older.intent.recipe),
            crate::sharing::receiver_playback_id(&successor.intent.recipe)
        );
        publish(&successor);
        assert_eq!(registry.supersede_predecessors(&state, &successor), 1);
        assert!(superseding(&older), "the replaced session retires");
        for untouched in [&other_player, &other_user, &successor, &newer] {
            assert!(
                !superseding(untouched),
                "only an older attempt of the same viewer and player"
            );
        }
        // Through the single retirement owner, which frees the registry slot.
        assert!(retired_within(&ReceiverStartActor(older.clone()), Duration::from_secs(5)).await);
        // Repeating the sweep finds nothing left to supersede.
        assert_eq!(registry.supersede_predecessors(&state, &successor), 0);
    }

    #[tokio::test]
    async fn sharing_receiver_supersede_never_precedes_successor_publication() {
        let registry = ReceiverStartRegistry::default();
        let state = Arc::new(crate::http::source_actor_test_state());
        let older = registered(&registry, "older", "player", 1);
        publish(&older);
        let successor = registered(&registry, "successor", "player", 1);
        // Not yet published: the predecessor keeps serving.
        assert_eq!(registry.supersede_predecessors(&state, &successor), 0);
        assert!(!superseding(&older));
        // A failed successor never publishes and supersedes nothing.
        successor.state.lock().expect("owner").start = Some(Err(ReceiverStartError::Unresolved));
        assert_eq!(registry.supersede_predecessors(&state, &successor), 0);
        assert!(!superseding(&older));
        // Nor does a published successor that is itself already retiring.
        publish(&successor);
        successor.state.lock().expect("owner").retirement_started = true;
        assert_eq!(registry.supersede_predecessors(&state, &successor), 0);
        assert!(!superseding(&older));
        successor.state.lock().expect("owner").retirement_started = false;
        // An older Start that publishes late never retires its replacement.
        assert_eq!(registry.supersede_predecessors(&state, &older), 0);
        assert!(!superseding(&successor));
        // Published and live: now, and only now, the predecessor retires.
        assert_eq!(registry.supersede_predecessors(&state, &successor), 1);
        assert!(superseding(&older));
        assert!(retired_within(&ReceiverStartActor(older), Duration::from_secs(5)).await);
    }
}

#[cfg(test)]
mod rewrap_tests {
    use super::*;
    #[test]
    fn sharing_receiver_current_rewrapped_capsule_preserves_actual_source_and_refuses_plaintext_changes(
    ) {
        let intent = super::tests::intent("rewrap");
        let key = plurx_core::secrets::CredentialKey::from_bytes([7; 32]);
        let server = Uuid::new_v4();
        let session = Uuid::new_v4();
        let incarnation = Uuid::new_v4();
        let received = ReceivedSource {
            credential: plurx_core::sharing::new_secret()
                .expect("real wire-valid retained credential"),
            viewer_hash: "a".repeat(64),
            endpoint: plurx_core::sharing::Endpoint {
                ipv4: std::net::Ipv4Addr::new(100, 64, 0, 2),
                ipv6: None,
                ts_fqdn: "source.example.ts.net".into(),
                port: 9443,
                spki_sha256: "b".repeat(64),
            },
            incarnation,
            receiver_presentation_affirmed: false,
            start: ReceivedStart::Direct(crate::http::sharing_direct_wire::SourceDirectStart {
                session_id: session.to_string(),
                control_epoch: 1,
                length: 10,
                mime: "video/mp4".into(),
            }),
        };
        let plaintext = serde_json::to_string(&UpstreamCapsuleOut {
            version: 1,
            reference: &intent.recipe.reference,
            file_id: &intent.recipe.file_id,
            file_revision: &intent.recipe.file_revision,
            source_request_id: intent.recipe.source_request_id,
            source_session_id: session,
            source_incarnation_id: incarnation,
            source_owner_epoch: 1,
            viewer_hash: &received.viewer_hash,
            endpoint: &received.endpoint,
            credential: received.credential.expose(),
        })
        .expect("canonical current capsule");
        let old = key
            .seal_sharing(
                SharingSecretPurpose::Upstream,
                server,
                intent.scope.import_id,
                &plaintext,
            )
            .expect("old ciphertext");
        let current = key
            .seal_sharing(
                SharingSecretPurpose::Upstream,
                server,
                intent.scope.import_id,
                &plaintext,
            )
            .expect("rewrapped ciphertext");
        assert_ne!(
            old.to_persist().expect("old persist"),
            current.to_persist().expect("current persist")
        );
        let binding = ReceiverSourceBinding {
            reference: intent.recipe.reference.clone(),
            file_id: intent.recipe.file_id.clone(),
            file_revision: intent.recipe.file_revision.clone(),
            source_request_id: intent.recipe.source_request_id,
            source_session_id: session,
            source_incarnation_id: incarnation,
            capability_envelope: current,
        };
        // The old envelope is never opened. Only authenticated current plaintext
        // can be compared with retained physical invocation metadata.
        let opened = key
            .open_sharing(
                SharingSecretPurpose::Upstream,
                server,
                intent.scope.import_id,
                &binding.capability_envelope,
            )
            .expect("authenticate current");
        let mut capsule: UpstreamCapsule =
            serde_json::from_str(opened.expose()).expect("strict current capsule");
        assert!(
            current_capsule_matches_received(&intent, &binding, &capsule, &received)
                .expect("lineage")
        );
        let mut malformed: serde_json::Value =
            serde_json::from_str(opened.expose()).expect("capsule JSON");
        malformed["credential"] = serde_json::Value::String("not a sharing secret".into());
        assert!(
            serde_json::from_value::<UpstreamCapsule>(malformed).is_err(),
            "strict wire grammar still refuses malformed credentials"
        );
        capsule.credential = plurx_core::sharing::new_secret().expect("distinct valid credential");
        assert_ne!(capsule.credential.expose(), received.credential.expose());
        assert!(
            !current_capsule_matches_received(&intent, &binding, &capsule, &received)
                .expect("lineage")
        );
        capsule.credential =
            plurx_core::secrets::Secret::from_cleartext(received.credential.expose());
        capsule.source_owner_epoch = 2;
        assert!(
            !current_capsule_matches_received(&intent, &binding, &capsule, &received)
                .expect("lineage")
        );
        capsule.source_owner_epoch = 1;
        capsule.source_request_id = Uuid::new_v4();
        assert!(
            !current_capsule_matches_received(&intent, &binding, &capsule, &received)
                .expect("lineage")
        );
        assert!(key
            .open_sharing(
                SharingSecretPurpose::Upstream,
                Uuid::new_v4(),
                intent.scope.import_id,
                &binding.capability_envelope
            )
            .is_err());
    }
}

/// Exercise the actual SQL-commit/writeback boundary against a live retained
/// actor. The fixture supplies no reconstructed actor, permission, or receipt.
#[cfg(test)]
pub(super) async fn test_actual_lease_commit_read_overlap(state: &AppState, session: Uuid) {
    let actor = state
        .sharing
        .receiver_starts
        .by_session(session)
        .expect("actual retained B actor");
    let held = actor.0.lease_observation.lock().await;
    let (_, mut attachment, received) = actor
        .current_delivery_attachment_locked(state)
        .await
        .expect("exact actual attachment before renewal");
    let route = state
        .store
        .media_session_route_by_incarnation(&attachment.owner.incarnation_id.to_string())
        .await
        .expect("actual route")
        .expect("retained actual route");
    let proof = state
        .store
        .receiver_relay_read_authority(&route)
        .await
        .expect("actual relay proof")
        .expect("current exact proof");
    let tuple = forwarding::ReceiverForwardTuple::from_read(&proof);
    let authority = state
        .store
        .prepare_receiver_session_authority(actor.0.intent.clone())
        .await
        .expect("fresh actual login authority")
        .expect("current actual scope");
    // Use a real later clock observation, never manufacture a future proof
    // timestamp. At most one tiny wake is needed for millisecond quantization.
    let previous_renewal_ms = attachment.owner.lease_expires_at_ms - 30_000;
    let later_ms = previous_renewal_ms + 1;
    let now = clock_ms();
    if now < later_ms {
        let delay_ms = u64::try_from(later_ms - now).expect("positive actual clock delay");
        assert!(
            delay_ms <= 1000,
            "actual clock must remain near the retained renewal"
        );
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
    }
    attachment.owner.now_ms = clock_ms();
    let new_lease = attachment.owner.now_ms + 30_000;
    assert!(new_lease > attachment.owner.lease_expires_at_ms);
    assert_ne!(
        state
            .store
            .renew_receiver_source_session(
                &authority,
                &ReceiverSourceRenewal {
                    attachment: attachment.clone(),
                    lease_expires_at_ms: new_lease,
                }
            )
            .await
            .expect("actual fenced renewal commit"),
        ReceiverSourceWrite::Refused
    );
    // SQL now carries the new exact lease; memory deliberately retains the
    // old lease until this fixture releases the same production owner lock.
    let mut reader = Box::pin(actor.current_delivery_attachment(state));
    let mut owner_reader = Box::pin(validate_owner(state, &tuple));
    let (attachment_blocked, owner_blocked) = tokio::join!(
        tokio::time::timeout(Duration::from_secs(1), &mut reader),
        tokio::time::timeout(Duration::from_secs(1), &mut owner_reader),
    );
    assert!(
        attachment_blocked.is_err(),
        "attachment reader must not observe an intermediate SQL/memory lease pair"
    );
    assert!(
        owner_blocked.is_err(),
        "actual owner proof must wait for complete SQL/memory writeback"
    );
    // The save step of a progress beat, meeting that same renewal.
    let beat = ReceiverProgressBeat {
        session_id: session.to_string(),
        sequence: 1,
        position_ms: 4_000,
        duration_ms: Some(60_000),
        watched: false,
    };
    let mut save =
        Box::pin(actor.save_progress_under_current_lease(state, actor.0.intent.user_id, &beat));
    assert!(
        tokio::time::timeout(Duration::from_secs(1), &mut save)
            .await
            .is_err(),
        "a beat must not be written under the lease a renewal just replaced"
    );
    attachment.owner.lease_expires_at_ms = new_lease;
    {
        let mut owned = actor.0.state.lock().expect("actual retained owner");
        owned.owner = Some(attachment.owner.clone());
        owned.source = Some(attachment.clone());
    }
    drop(held);
    let (_, observed, actual_received) = tokio::time::timeout(Duration::from_secs(9), reader)
        .await
        .expect("finite actual attachment read after writeback")
        .expect("exact actual renewed attachment");
    // A queued real renewal may have completed after the paused writeback.
    // The reader still checked its exact current SQL lease under this lock.
    assert!(observed.owner.lease_expires_at_ms >= new_lease);
    assert_eq!(observed.owner.owner_epoch, attachment.owner.owner_epoch);
    assert_eq!(observed.owner.session_id, session);
    assert!(Arc::ptr_eq(&actual_received, &received));
    let actual_owner = tokio::time::timeout(Duration::from_secs(9), owner_reader)
        .await
        .expect("finite actual owner proof after writeback")
        .expect("exact retained owner proof");
    assert!(Arc::ptr_eq(&actual_owner.0, &actor.0));
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(9), save)
            .await
            .expect("finite actual save after writeback"),
        Ok((
            plurx_core::sharing_receiver_progress::ReceiverProgressOutcome::Applied,
            None
        )),
        "the beat is saved under the renewed lease"
    );
}

#[cfg(all(test, unix))]
#[path = "shared_receiver_outage_tests.rs"]
mod owner_outage_tests;

#[cfg(test)]
mod outage_policy_tests {
    use super::*;
    use crate::sharing::SharingObservation;

    /// Only an affirmative answer ends a receiver as revoked: a store that
    /// cannot answer is an outage and a stopping owner has nothing to decide.
    #[test]
    fn receiver_delivery_observation_separates_outage_ending_and_refusal() {
        assert_eq!(
            delivery_observation(&Ok::<(), _>(())),
            SharingObservation::Current
        );
        assert_eq!(
            delivery_observation::<()>(&Err(ReceiverStartError::Unknown)),
            SharingObservation::Unknown
        );
        assert_eq!(
            delivery_observation::<()>(&Err(ReceiverStartError::Ending)),
            SharingObservation::Ending
        );
        assert_eq!(
            delivery_observation::<()>(&Err(ReceiverStartError::Unresolved)),
            SharingObservation::Revoked
        );
        assert_eq!(
            delivery_observation::<()>(&Err(ReceiverStartReason::AuthorityAbsent.into())),
            SharingObservation::Revoked
        );
    }

    /// A6 M3: the connection monitor's time term. A lapsed deadline wakes a
    /// look at once (1 ms past it), not a re-sleep; one still ahead (a
    /// renewal moved it) waits for it again.
    #[test]
    fn a_lapsed_delivery_deadline_looks_and_a_moved_one_waits() {
        assert_eq!(super::until_past(Some(100), 40), Duration::from_millis(61));
        assert_eq!(super::until_past(Some(100), 200), Duration::from_millis(1));
        assert_eq!(super::until_past(None, 200), Duration::from_secs(1));
        assert!(!super::lapsed(Some(100), 100));
        assert!(super::lapsed(Some(100), 101));
        assert!(super::lapsed(None, 0));
        let source = include_str!("shared_receiver_playback.rs");
        let monitor = &source[source.find("'monitor: loop {").expect("monitor")..];
        let wait = &monitor[..monitor.find("Re-armed before the look").expect("wait")];
        assert!(
            wait.contains("if lapsed(actor.delivery_deadline_ms(login_expires_at_ms), clock_ms())")
        );
        assert!(wait.contains("std::pin::pin!(watch.changed())"));
    }

    /// An empty exact read inside the owner's own lease can only be a
    /// non-temporal fact (a revoked grant, a logout, a replaced owner): it
    /// revokes at once. Only after the lease has passed is it unknown.
    #[test]
    fn receiver_absence_inside_the_lease_is_affirmative_and_after_it_unknown() {
        let owner = |now_ms, lease_expires_at_ms| {
            plurx_core::sharing_receiver_sessions::ReceiverSourceOwner {
                incarnation_id: uuid::Uuid::nil(),
                session_id: uuid::Uuid::nil(),
                owner_node_id: String::new(),
                owner_epoch: 1,
                request_id: String::new(),
                lease_expires_at_ms,
                now_ms,
            }
        };
        assert_eq!(
            absence(&owner(1_000, 30_000)),
            ReceiverStartError::Refused(ReceiverStartReason::AuthorityAbsent)
        );
        assert_eq!(absence(&owner(30_000, 30_000)), ReceiverStartError::Unknown);
        assert_eq!(absence(&owner(31_000, 30_000)), ReceiverStartError::Unknown);
    }

    /// While a renewal may have committed unseen, an empty read inside the
    /// retained lease is unknown: the route may carry the pending lease.
    #[test]
    fn a_pending_renewal_keeps_an_empty_read_unknown() {
        let owner = plurx_core::sharing_receiver_sessions::ReceiverSourceOwner {
            incarnation_id: uuid::Uuid::nil(),
            session_id: uuid::Uuid::nil(),
            owner_node_id: String::new(),
            owner_epoch: 1,
            request_id: String::new(),
            lease_expires_at_ms: 30_000,
            now_ms: 1_000,
        };
        assert_eq!(
            absence_given(&owner, None),
            ReceiverStartError::Refused(ReceiverStartReason::AuthorityAbsent)
        );
        assert_eq!(
            absence_given(&owner, Some(40_000)),
            ReceiverStartError::Unknown
        );
        let locked = between(
            include_str!("shared_receiver_playback.rs"),
            "async fn current_delivery_attachment_locked(",
            "// Cleanup-only refresh after actual start ownership joins.",
        );
        assert!(locked.contains("committed.lease_expires_at_ms = lease;"));
        assert!(locked.contains("owned.pending_lease = None;"));
    }

    /// A Source that is unreachable or busy is unavailable, never a refusal
    /// that retires the viewer's session.
    #[test]
    fn receiver_peer_failures_are_unavailable_not_refusals() {
        use crate::sharing_client::PeerError;
        assert_eq!(
            peer_failure(PeerError::Unavailable),
            ReceiverStartError::PeerUnavailable
        );
        assert_eq!(
            peer_failure(PeerError::Busy {
                retry_after_secs: 2
            }),
            ReceiverStartError::PeerUnavailable
        );
        assert_eq!(
            peer_failure(PeerError::Rejected(axum::http::StatusCode::GONE)),
            ReceiverStartError::Refused(ReceiverStartReason::SourceFailed {
                status: 410,
                code: crate::sharing::start_decode::SOURCE_START_UNRECOGNIZED,
                stage: None,
            })
        );
        assert_eq!(
            peer_failure(PeerError::Authentication),
            ReceiverStartError::Refused(ReceiverStartReason::SourceAuthentication)
        );
    }

    fn between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
        let from = source.find(start).expect(start);
        let to = from + source[from..].find(end).expect(end);
        &source[from..to]
    }

    /// An owner that fails after publishing ends the response still being
    /// handed over: that answer names the owner's reason, not the cleanup
    /// the response ran into, and only an attempt nothing failed is "stopped".
    #[tokio::test]
    async fn a_response_ended_by_its_owner_names_the_owners_reason() {
        let registry = ReceiverStartRegistry::default();
        let request = super::tests::player_intent("attempt", "player", 7);
        let wrapper = super::tests::wrapper(&request);
        let (entry, _) = registry
            .register(request, "attempt".into(), "player", &wrapper)
            .expect("owned attempt");
        let actor = ReceiverStartActor(entry.clone());
        let ended = |error| {
            let owned = entry.state.lock().expect("owner");
            actor.ended_as(&owned, error)
        };
        assert_eq!(
            ended(ReceiverStartError::Capacity),
            ReceiverStartError::Capacity
        );
        entry.stop.cancel();
        assert_eq!(
            ended(ReceiverStartError::Capacity),
            ReceiverStartReason::Stopped.into()
        );
        entry.state.lock().expect("owner").start =
            Some(Err(ReceiverStartReason::WriteRefused.into()));
        assert_eq!(
            ended(ReceiverStartError::Ending),
            ReceiverStartReason::WriteRefused.into()
        );
        entry.state.lock().expect("owner").start = Some(Err(ReceiverStartError::Unknown));
        assert_eq!(
            ended(ReceiverStartError::Ending),
            ReceiverStartReason::StoreUnavailable.into()
        );
    }

    /// AC-10: the Start owner names every failure. Its body has no unnamed
    /// "unresolved", and it enters every step of its own, in order, so a
    /// failure's step is the one it stopped at.
    #[test]
    fn the_start_owner_names_every_failure_and_enters_every_step() {
        let owner = between(
            include_str!("shared_receiver_playback.rs"),
            "async fn run_owner(",
            "let mut renewal = tokio::time::interval(",
        );
        assert!(!owner.contains("ReceiverStartError::Unresolved"));
        assert!(!owner.contains("ReceiverStartError::Unavailable"));
        let mut from = 0;
        for step in [
            "Authority",
            "RequestClaim",
            "OwnerAssignment",
            "Activation",
            "SourceConnect",
            "Presentation",
            "CapabilitySeal",
            "SourceStatus",
            "Projection",
            "Attachment",
            "Publication",
            "DeliveryGrant",
        ] {
            let entered = format!("entry.enter(ReceiverStartStep::{step});");
            assert_eq!(owner.matches(&entered).count(), 1, "{step}");
            let at = owner.find(&entered).expect("entered step");
            assert!(at >= from, "{step} is entered out of order");
            from = at;
        }
        assert!(owner[from..].contains("owned.step = ReceiverStartStep::Published;"));
    }

    /// The receiver monitor, the owner loop and the Source body monitor all
    /// resolve an unknown proof through the cluster layer's `UnknownSpan`;
    /// none ends a session on a failed read.
    #[test]
    fn sharing_monitors_resolve_unknown_proofs_through_the_outage_policy() {
        let receiver = include_str!("shared_receiver_playback.rs");
        let monitor = between(
            receiver,
            "pub(crate) fn retain_accepted_connection(",
            "// A session handed over to its own viewer's successor",
        );
        assert!(monitor.contains("span.resolve("));
        assert!(monitor.contains("begin_outage_retirement"));
        assert!(!monitor.contains(".await.is_err()"));
        let owner = between(receiver, "fn renewal_decision(", "async fn run_owner(");
        assert!(owner.contains("Err(ReceiverStartError::Unknown) if lease_expires_at_ms >"));
        assert!(owner.contains("last_progress_at()"));
        let cuts = between(
            receiver,
            "fn retirement_cuts_transports(",
            "fn retain_dispatch(",
        );
        assert!(cuts.contains("owned.retirement_cuts"));
        let source = include_str!("shared_library.rs");
        let body = between(
            source,
            "pub(super) async fn guard_source_response(",
            "// EOF only releases the stream's copy.",
        );
        assert!(body.contains("observed = source_content_observation(&state, &authority)"));
        assert!(body.contains("span.resolve("));
        assert!(!body.contains("current = source_content_current(&state, &authority) =>"));
        let observation = between(
            source,
            "async fn source_content_observation(",
            "pub(super) async fn source_art_scope_current(",
        );
        assert!(observation.contains("SharingObservation::of_floor("));
        assert_eq!(
            observation.matches("SharingObservation::of_term(").count(),
            3
        );
    }
}

/// One line per HLS resource B relays from the Source: its name (never its
/// query), status, bytes sent against the declared length, how long it took,
/// any `Range` header, and whether the body completed. Debug normally; info
/// when the body did not complete or took longer than one advertised target
/// duration, which is when a player can starve on it.
pub(crate) mod relay_log {
    use std::time::Duration;
    use tokio::time::Instant;

    /// The client's own header, so at most 64 bytes of it reach a log line.
    /// `to_str` already admitted only visible ASCII.
    pub(crate) fn bounded_range(range: &str) -> String {
        range.chars().take(64).collect()
    }

    fn slow() -> Duration {
        Duration::from_secs(u64::from(
            plurx_core::transcode::ROLLING_PRESENTATION_TARGET_SECS,
        ))
    }

    /// A refused open. Capacity and a busy resource are answered with a
    /// retry and say nothing new on their own: debug. Anything else: info.
    pub(crate) fn refused(
        resource: &str,
        range: Option<&str>,
        elapsed: Duration,
        error: &super::ReceiverStartError,
    ) {
        macro_rules! line {
            ($level:ident) => {
                tracing::$level!(
                    target: "plurx::sharing",
                    resource,
                    range = range.unwrap_or(""),
                    error_class = ?error,
                    elapsed_ms = elapsed.as_millis() as u64,
                    "receiver HLS resource refused"
                )
            };
        }
        if matches!(
            error,
            super::ReceiverStartError::Capacity | super::ReceiverStartError::ResourceBusy { .. }
        ) {
            line!(debug);
        } else {
            line!(info);
        }
    }

    pub(crate) struct Relayed {
        resource: String,
        range: Option<String>,
        status: u16,
        length: u64,
        sent: u64,
        started: Instant,
        complete: bool,
        failed: bool,
    }
    impl Relayed {
        pub(crate) fn new(
            resource: &str,
            range: Option<String>,
            status: u16,
            length: u64,
            started: Instant,
        ) -> Self {
            Self {
                resource: resource.to_owned(),
                range,
                status,
                length,
                sent: 0,
                started,
                complete: length == 0,
                failed: false,
            }
        }
        pub(crate) fn frame<E>(&mut self, frame: &Result<bytes::Bytes, E>) {
            match frame {
                Ok(bytes) => {
                    self.sent = self.sent.saturating_add(bytes.len() as u64);
                    self.complete = self.sent >= self.length;
                }
                Err(_) => self.failed = true,
            }
        }
    }
    impl Drop for Relayed {
        fn drop(&mut self) {
            let elapsed = self.started.elapsed();
            let complete = self.complete && !self.failed;
            macro_rules! line {
                ($level:ident) => {
                    tracing::$level!(
                        target: "plurx::sharing",
                        resource = %self.resource,
                        status = self.status,
                        bytes = self.sent,
                        length = self.length,
                        complete,
                        elapsed_ms = elapsed.as_millis() as u64,
                        range = self.range.as_deref().unwrap_or(""),
                        "receiver HLS resource relayed"
                    )
                };
            }
            if !complete || elapsed > slow() {
                line!(info);
            } else {
                line!(debug);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::Arc;

        fn capture() -> (Arc<crate::logbuf::LogBuffer>, impl Sized) {
            use tracing_subscriber::prelude::*;
            let logs = Arc::new(crate::logbuf::LogBuffer::new(16));
            let guard = tracing::subscriber::set_default(
                tracing_subscriber::registry().with(crate::logbuf::BufferLayer(Arc::clone(&logs))),
            );
            (logs, guard)
        }

        /// A segment whose body stops short is reported at info with what was
        /// sent; a whole, prompt one only at debug. No query value is logged.
        #[tokio::test(start_paused = true)]
        async fn relayed_resources_report_bytes_completion_and_slowness() {
            let (logs, _guard) = capture();
            let ok: Result<bytes::Bytes, std::io::Error> =
                Ok(bytes::Bytes::from_static(b"0123456789"));
            let mut whole = Relayed::new("seg00001.m4s", None, 200, 10, Instant::now());
            whole.frame(&ok);
            drop(whole);
            let mut short = Relayed::new(
                "seg00002.m4s",
                Some("bytes=0-".into()),
                200,
                40,
                Instant::now(),
            );
            short.frame(&ok);
            drop(short);
            let started = Instant::now();
            let mut slow = Relayed::new("seg00003.m4s", None, 200, 10, started);
            slow.frame(&ok);
            tokio::time::advance(Duration::from_secs(17)).await;
            drop(slow);
            let lines: Vec<String> = logs
                .tail("debug", 16)
                .into_iter()
                .map(|entry| format!("{} {}", entry.level, entry.message))
                .collect();
            assert_eq!(lines.len(), 3, "{lines:?}");
            assert!(
                lines[0].starts_with("DEBUG receiver HLS resource relayed"),
                "{}",
                lines[0]
            );
            assert!(
                lines[0].contains("resource=seg00001.m4s") && lines[0].contains("complete=true")
            );
            assert!(
                lines[1].starts_with("INFO receiver HLS resource relayed"),
                "{}",
                lines[1]
            );
            for field in [
                "resource=seg00002.m4s",
                "bytes=10",
                "length=40",
                "complete=false",
                "range=\"bytes=0-\"",
            ] {
                assert!(lines[1].contains(field), "{field} in {}", lines[1]);
            }
            assert!(
                lines[2].starts_with("INFO receiver HLS resource relayed"),
                "{}",
                lines[2]
            );
            assert!(
                lines[2].contains("complete=true") && lines[2].contains("elapsed_ms=17000"),
                "{}",
                lines[2]
            );
        }

        /// The receiver's own mapping of a Source answer: unavailable for
        /// now (a 503 with Retry-After) keeps its session, through both its
        /// Status owner and its resource relay; a refusal does not.
        #[test]
        fn a_source_retry_keeps_the_receiver_session_and_a_refusal_does_not() {
            use crate::sharing_client::PeerError;
            assert!(matches!(
                super::super::peer_failure(crate::sharing_client::peer_status_refusal(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    Some(&axum::http::HeaderValue::from_static("1"))
                )),
                super::super::ReceiverStartError::PeerUnavailable
            ));
            assert!(matches!(
                super::super::peer_failure(PeerError::Busy {
                    retry_after_secs: 1
                }),
                super::super::ReceiverStartError::PeerUnavailable
            ));
            assert!(matches!(
                super::super::peer_failure(crate::sharing_client::peer_status_refusal(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    None
                )),
                super::super::ReceiverStartError::Refused(_)
            ));
            assert!(matches!(
                super::super::peer_failure(PeerError::InvalidResponse),
                super::super::ReceiverStartError::Refused(_)
            ));
        }

        /// The client's Range is bounded, and a retry answer is not news.
        #[test]
        fn relay_refusals_and_ranges_are_bounded_and_leveled() {
            let (logs, _guard) = capture();
            assert_eq!(bounded_range(&"x".repeat(200)).len(), 64);
            assert_eq!(bounded_range("bytes=0-1023"), "bytes=0-1023");
            refused(
                "seg00001.m4s",
                None,
                Duration::ZERO,
                &super::super::ReceiverStartError::Capacity,
            );
            refused(
                "seg00001.m4s",
                None,
                Duration::ZERO,
                &super::super::ReceiverStartError::ResourceBusy {
                    retry_after_secs: 1,
                },
            );
            refused(
                "seg00001.m4s",
                None,
                Duration::ZERO,
                &super::super::ReceiverStartError::Unresolved,
            );
            let levels: Vec<String> = logs
                .tail("debug", 16)
                .into_iter()
                .map(|entry| entry.level)
                .collect();
            assert_eq!(levels, ["DEBUG", "DEBUG", "INFO"]);
        }
    }
}
