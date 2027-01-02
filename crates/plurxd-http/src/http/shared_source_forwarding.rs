//! Source forwarding carries routing evidence, never an adopted worker proof.
//! The parent validates its actual invocation and owns every durable custody CAS.
use super::super::shared_request_budget::{self as budget, Budget};
use super::*;
use crate::{
    media_sessions::{SOURCE_LOCATE_FILESYSTEM_HEADER, SOURCE_LOCATE_FILESYSTEM_V1},
    sharing_connection_custody::{
        AcceptedDriverId, CapturedIngressObligation, DriverClosureReceipt,
    },
    state::AppState,
};
use axum::{
    body::{Body, Bytes},
    extract::{FromRequestParts, State},
    http::{request::Parts, Request},
    middleware::Next,
    response::{IntoResponse, Response},
};
use futures_util::{FutureExt, StreamExt};
use plurx_core::{cluster::membership_types::ActivityPeer, playback_principal::PlaybackPrincipal};
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tower::ServiceExt;

pub(crate) const LOCATE_PATH: &str = "/internal/cluster/sharing/source/locate";
pub(crate) const PREPARE_PATH: &str = "/internal/cluster/sharing/source/prepare";
pub(crate) const CONTROL_PATH: &str = "/internal/cluster/sharing/source/control";
pub(crate) const FORWARD_PATH: &str = "/internal/cluster/sharing/source/forward";
pub(crate) const REGISTER_PATH: &str = "/internal/cluster/sharing/source/register";
pub(crate) const ACK_PATH: &str = "/internal/cluster/sharing/source/ack";
pub(crate) const MAX_WIRE_BYTES: usize = 1024 * 1024;
const MAX_PUBLIC_BODY: usize = 128 * 1024;
const MAX_REPLY_BYTES: usize = 64 * 1024;
const HELD_MAX: usize = 512;
static MEDIA_REQUESTS: std::sync::LazyLock<Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(16)));
static CONTROL_REQUESTS: std::sync::LazyLock<Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(16)));
static CLEANUP_REQUESTS: std::sync::LazyLock<Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(8)));
fn credit(operation: Operation) -> Result<tokio::sync::OwnedSemaphorePermit, ApiError> {
    credit_from(
        operation,
        &MEDIA_REQUESTS,
        &CONTROL_REQUESTS,
        &CLEANUP_REQUESTS,
    )
}
fn credit_from(
    operation: Operation,
    media: &Arc<tokio::sync::Semaphore>,
    control: &Arc<tokio::sync::Semaphore>,
    cleanup: &Arc<tokio::sync::Semaphore>,
) -> Result<tokio::sync::OwnedSemaphorePermit, ApiError> {
    let credits = if operation.media() {
        media
    } else if matches!(operation, Operation::End | Operation::Status) {
        cleanup
    } else {
        control
    };
    Arc::clone(credits)
        .try_acquire_owned()
        .map_err(|_| saturated())
}

/// A full credit pool is load, not an outage: typed 429 with `Retry-After`,
/// which the client-facing retry path carries through.
pub(super) fn saturated() -> ApiError {
    ApiError::TypedRetry {
        status: StatusCode::TOO_MANY_REQUESTS,
        code: "sharing_capacity_busy",
        message: "Shared playback capacity is busy; retry shortly".to_owned(),
        retry_after_seconds: 1,
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ForwardAuthority {
    pub credential_hash: String,
    pub principal: PlaybackPrincipal,
    pub owner_node_id: String,
    pub incarnation_id: Uuid,
    pub dispatch_generation: i64,
    pub expected_registry_boot: Uuid,
    pub reference: SourcePlaybackTarget,
    pub request_id: Uuid,
    pub request_fingerprint: String,
    pub playback_id: String,
    /// Claimed routing identity: the adapter compares the actual assignment's
    /// centralized custody identity, never authenticates from this string.
    pub owner_identity: String,
    pub cleanup_only: bool,
}
impl ForwardAuthority {
    pub(super) fn owner_identity(&self) -> &str {
        &self.owner_identity
    }
    fn valid(&self) -> bool {
        valid_hash(&self.credential_hash)
            && valid_hash(&self.request_fingerprint)
            && valid_hash(&self.owner_identity)
            && valid_node(&self.owner_node_id)
            && valid_uuid(self.incarnation_id)
            && valid_uuid(self.request_id)
            && self.dispatch_generation == 1
            && valid_uuid(self.expected_registry_boot)
            && self.principal.valid_admission_shape()
            && matches!(self.principal, PlaybackPrincipal::Sharing { .. })
            && !self.playback_id.is_empty()
            && self.playback_id.len() <= 128
            && !self.playback_id.chars().any(char::is_control)
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FreshAuthority {
    pub credential_hash: String,
    pub principal: PlaybackPrincipal,
    pub candidate_node_id: String,
    pub expected_registry_boot: Option<Uuid>,
    pub reference: SourcePlaybackTarget,
    pub request_id: Uuid,
}
impl FreshAuthority {
    fn valid(&self) -> bool {
        valid_hash(&self.credential_hash)
            && valid_uuid(self.request_id)
            && valid_node(&self.candidate_node_id)
            && self.expected_registry_boot.is_none_or(valid_uuid)
            && self.principal.valid_admission_shape()
            && matches!(self.principal, PlaybackPrincipal::Sharing { .. })
    }
}

pub(super) enum ForwardRoute {
    Local,
    Retained(Box<ForwardAuthority>),
    Fresh(Box<FreshAuthority>),
    Pending(Box<FreshAuthority>),
    /// An End for a request no member's ledger, entry or pin names.
    Unadmitted,
}
fn remote_operation_allowed(route: &ForwardRoute, operation: Operation) -> bool {
    match route {
        ForwardRoute::Fresh(_) => operation == Operation::Start,
        ForwardRoute::Pending(authority) => {
            authority.expected_registry_boot.is_some_and(valid_uuid)
                && matches!(
                    operation,
                    Operation::Start | Operation::Status | Operation::End
                )
        }
        ForwardRoute::Retained(_) => true,
        ForwardRoute::Local | ForwardRoute::Unadmitted => false,
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ForwardIngress {
    pub node_id: String,
    pub driver: AcceptedDriverId,
    pub registration_sequence: Option<u64>,
}
impl ForwardIngress {
    fn valid(&self) -> bool {
        valid_node(&self.node_id)
            && self.driver.valid()
            && self
                .registration_sequence
                .is_none_or(|sequence| (1..=9_007_199_254_740_991).contains(&sequence))
    }
}
#[derive(Clone)]
struct ForwardAuthentication {
    authority: ForwardAuthority,
    ingress: ForwardIngress,
    deadline: Instant,
    receiver_range: bool,
    /// The ingress carried the receiver's `stage-v1` affirmation.
    receiver_start_refusal_stage: bool,
}
#[derive(Clone)]
pub(in crate::http) struct SourceHeaders {
    budget: Option<Budget>,
    headers: HeaderMap,
    forwarded: Option<ForwardAuthentication>,
    fresh: Option<(String, PlaybackPrincipal, Instant)>,
    receiver_range: Option<bool>,
}
impl From<HeaderMap> for SourceHeaders {
    fn from(headers: HeaderMap) -> Self {
        Self {
            headers,
            budget: None,
            forwarded: None,
            fresh: None,
            receiver_range: None,
        }
    }
}
impl std::ops::Deref for SourceHeaders {
    type Target = HeaderMap;
    fn deref(&self) -> &HeaderMap {
        &self.headers
    }
}
impl<S: Send + Sync> FromRequestParts<S> for SourceHeaders {
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self {
            headers: parts.headers.clone(),
            budget: parts.extensions.get::<Budget>().copied(),
            forwarded: parts.extensions.get::<ForwardAuthentication>().cloned(),
            fresh: None,
            receiver_range: None,
        })
    }
}
impl SourceHeaders {
    // Called by the actual worker only after current grant/reference authentication.
    pub(super) fn verified_fresh(
        hash: String,
        principal: PlaybackPrincipal,
        deadline: Instant,
    ) -> Self {
        Self {
            headers: HeaderMap::new(),
            budget: None,
            forwarded: None,
            fresh: Some((hash, principal, deadline)),
            receiver_range: Some(false),
        }
    }
    pub(super) fn with_receiver_range(mut self, ready: bool) -> Self {
        self.receiver_range = Some(ready);
        self
    }
    pub(super) fn deadline(&self, budget: Duration) -> Instant {
        let local = Instant::now() + budget;
        let local = self.budget.map_or(local, |clock| local.min(clock.work()));
        self.forwarded
            .as_ref()
            .map_or(local, |auth| local.min(auth.deadline))
    }
    pub(super) fn cleanup_only(&self) -> bool {
        self.forwarded
            .as_ref()
            .is_some_and(|auth| auth.authority.cleanup_only)
    }
    pub(super) fn forwarded_ingress(&self) -> Option<&ForwardIngress> {
        self.forwarded.as_ref().map(|auth| &auth.ingress)
    }
    /// Whether this operation reached its owner through a Source ingress: by
    /// the retained forwarded envelope, or by the fresh preparation that
    /// precedes it and starts the owned task. Either way the receiver's own
    /// headers stopped at that ingress, which already applied them to the
    /// recipe, so their absence here says nothing about the receiver.
    /// Whether the receiver affirmed `stage-v1`: carried by the forward for a
    /// forwarded owner, or this request's own header at the ingress.
    pub(super) fn receiver_start_refusal_stage(&self) -> bool {
        match &self.forwarded {
            Some(auth) => auth.receiver_start_refusal_stage,
            None => super::receiver_presentation::authenticated_receiver_start_refusal_stage(
                &self.headers,
            ),
        }
    }
    pub(super) fn arrived_forwarded(&self) -> bool {
        self.forwarded.is_some() || self.fresh.is_some()
    }
}
pub(crate) trait AuthenticationHeaders {
    fn authenticated_receiver_presentation(&self) -> Option<bool> {
        None
    }
    fn raw_headers(&self) -> &HeaderMap;
    fn authenticated_hash(&self) -> Option<&str> {
        None
    }
    fn authenticated_principal(&self) -> Option<&PlaybackPrincipal> {
        None
    }
}
impl AuthenticationHeaders for HeaderMap {
    fn raw_headers(&self) -> &HeaderMap {
        self
    }
}
impl AuthenticationHeaders for SourceHeaders {
    fn authenticated_receiver_presentation(&self) -> Option<bool> {
        self.forwarded
            .as_ref()
            .map(|auth| auth.receiver_range)
            .or(self.receiver_range)
    }
    fn raw_headers(&self) -> &HeaderMap {
        &self.headers
    }
    fn authenticated_hash(&self) -> Option<&str> {
        self.forwarded
            .as_ref()
            .map(|auth| auth.authority.credential_hash.as_str())
            .or_else(|| self.fresh.as_ref().map(|auth| auth.0.as_str()))
    }
    fn authenticated_principal(&self) -> Option<&PlaybackPrincipal> {
        self.forwarded
            .as_ref()
            .map(|auth| &auth.authority.principal)
            .or_else(|| self.fresh.as_ref().map(|auth| &auth.1))
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    Start,
    Status,
    VodStatus,
    Control,
    Resources,
    Direct,
    End,
}
impl Operation {
    fn budget(self) -> Duration {
        match self {
            Self::Start => Duration::from_secs(305),
            Self::Resources | Self::Direct => budget::DIRECT,
            _ => budget::CONTROL,
        }
    }
    fn media(self) -> bool {
        matches!(self, Self::Resources | Self::Direct)
    }
    fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Status => "status",
            Self::VodStatus => "vod_status",
            Self::Control => "control",
            Self::Resources => "resources",
            Self::Direct => "direct",
            Self::End => "end",
        }
    }
}
/// Where a forwarding handler stood when it refused. Every refusal these
/// handlers return themselves is the same bare status on the wire (an
/// unsigned 503 between members), so the stage is written down here, once,
/// at the handler's single exit. A handler names each step before taking it.
/// The receiver-facing route shape, logged instead of the caller's own path.
pub(super) const INGRESS_ROUTE: &str = "/sharing/v1/items/{item}/files/{file}/sessions";
struct RefusalTrace {
    stage: &'static str,
    operation: Option<Operation>,
    request_id: Option<Uuid>,
}
impl RefusalTrace {
    fn new(stage: &'static str) -> Self {
        Self {
            stage,
            operation: None,
            request_id: None,
        }
    }
    fn at(&mut self, stage: &'static str) {
        self.stage = stage;
    }
    fn refuse(self, path: &'static str, error: ApiError) -> Response {
        // A typed retry (a full credit pool, a start still preparing on the
        // viewer's clock) is an answer the caller acts on, not a refusal.
        let answer = matches!(error, ApiError::TypedRetry { .. });
        let response = error.into_response();
        let error_class = match response.status() {
            StatusCode::UNAUTHORIZED => "unauthorized",
            StatusCode::BAD_REQUEST => "invalid",
            StatusCode::CONFLICT => "conflict",
            StatusCode::TOO_MANY_REQUESTS => "busy",
            StatusCode::SERVICE_UNAVAILABLE => "unavailable",
            _ => "refused",
        };
        let operation = self.operation.map_or("unknown", Operation::name);
        let request_id = self.request_id.map(|id| id.to_string()).unwrap_or_default();
        // The public ingress refuses before any credential check; an
        // unauthenticated caller must not be able to raise warn lines.
        let pre_authentication = path == INGRESS_ROUTE
            && matches!(
                response.status(),
                StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED
            );
        if answer || pre_authentication {
            tracing::debug!(target: "plurx::sharing", stage = self.stage, error_class, operation, request_id = %request_id, path, status = response.status().as_u16(), "Source forwarding answered a retry");
        } else {
            tracing::warn!(target: "plurx::sharing", stage = self.stage, error_class, operation, request_id = %request_id, path, status = response.status().as_u16(), "Source forwarding refused");
        }
        response
    }
}
fn operation(path: &str, body: &[u8]) -> Result<Operation, ApiError> {
    let parts: Vec<_> = path.split('/').collect();
    match parts.as_slice() {
        ["", "sharing", "v1", "items", item, "files", file, "sessions"] => {
            parse_start_request(body, item, file)?;
            Ok(Operation::Start)
        }
        ["", "sharing", "v1", "items", item, "files", file, "sessions", request, action] => {
            match *action {
                "vod-status" => {
                    parse_live_operation(body, item, file, request, false)?;
                    Ok(Operation::VodStatus)
                }
                "control" => {
                    parse_live_operation(body, item, file, request, true)?;
                    Ok(Operation::Control)
                }
                "resources" => {
                    parse_resource_request(body, item, file, request)?;
                    Ok(Operation::Resources)
                }
                "direct" => {
                    direct::parse_direct_request(body, item, file, request)?;
                    Ok(Operation::Direct)
                }
                "status" | "end" => {
                    parse_operation_request(body, item, file, request)?;
                    Ok(if *action == "end" {
                        Operation::End
                    } else {
                        Operation::Status
                    })
                }
                _ => Err(invalid()),
            }
        }
        _ => Err(invalid()),
    }
}
fn routing_recipe(path: &str, body: &[u8]) -> Result<Vec<u8>, ApiError> {
    let parts: Vec<_> = path.split('/').collect();
    match parts.as_slice() {
        ["", "sharing", "v1", "items", item, "files", file, "sessions"] => {
            Ok(parse_start_request(body, item, file)?.canonical_recipe)
        }
        ["", "sharing", "v1", "items", item, "files", file, "sessions", request, action]
            if matches!(*action, "status" | "end") =>
        {
            Ok(parse_operation_request(body, item, file, request)?
                .start
                .canonical_recipe)
        }
        _ => Err(invalid()),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ForwardRequest {
    path: String,
    canonical_body: String,
    operation: Operation,
    authority: ForwardAuthority,
    ingress: ForwardIngress,
    remaining_ms: u32,
    hop: u8,
    /// The receiver's Start refusal affirmation (`stage-v1`), carried to an
    /// owner that advertises
    /// [`plurx_core::store::sharing_source_sessions::SOURCE_START_REFUSAL_STAGE_CAPABILITY`].
    /// Absent from an older ingress; never sent to an older owner, whose
    /// strict decoder would refuse the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receiver_start_refusal: Option<String>,
}
/// The forward wire's value for the receiver's `stage-v1` affirmation: sent
/// only when the receiver affirmed it and the owner's current heartbeat says
/// it decodes the field.
fn forward_start_refusal(receiver_affirmed: bool, owner_capable: bool) -> Option<String> {
    (receiver_affirmed && owner_capable)
        .then(|| super::receiver_presentation::START_REFUSAL_RECEIVER_HEADER_VALUE.to_owned())
}
/// The field for a forwarded Start to `owner`, read at most once per Start
/// (`known` keeps the answer for the next hop to the same owner). The owner's
/// capability is an advisory read of the local replica. A slow or failed
/// read sends no field and leaves time for the Start itself.
async fn start_refusal_field(
    state: &AppState,
    headers: &HeaderMap,
    op: Operation,
    owner: &str,
    deadline: Instant,
    known: &mut Option<(String, Option<String>)>,
) -> Option<String> {
    if op != Operation::Start
        || !super::receiver_presentation::authenticated_receiver_start_refusal_stage(headers)
    {
        return None;
    }
    if let Some((_, field)) = known.as_ref().filter(|(node, _)| node == owner) {
        return field.clone();
    }
    let probe_deadline = start_refusal_probe_deadline(tokio::time::Instant::from_std(deadline))?;
    let capable = match tokio::time::timeout_at(
        probe_deadline,
        state.store.source_start_refusal_stage_capable(owner),
    )
    .await
    {
        Ok(Ok(capable)) => capable,
        Ok(Err(error)) => {
            tracing::debug!(target: "plurx::sharing", owner, error = %error, "Start refusal stage capability unread; forwarding without it");
            false
        }
        Err(_) => {
            tracing::debug!(target: "plurx::sharing", owner, "Start refusal stage capability read reached its advisory deadline; forwarding without it");
            false
        }
    };
    let field = forward_start_refusal(true, capable);
    *known = Some((owner.to_owned(), field.clone()));
    field
}
fn start_refusal_probe_deadline(deadline: tokio::time::Instant) -> Option<tokio::time::Instant> {
    // The forwarding envelope needs more than 100 ms for the owner's reply.
    let available = deadline.checked_sub(Duration::from_millis(101))?;
    (available > tokio::time::Instant::now())
        .then(|| crate::media_pool::advisory_share(available, Duration::from_millis(50)))
}

/// What a forwarded owner takes from that field: only the exact affirmation.
fn forwarded_start_refusal(field: Option<&str>) -> bool {
    field == Some(super::receiver_presentation::START_REFUSAL_RECEIVER_HEADER_VALUE)
}
impl ForwardRequest {
    fn valid_transport(&self, node: &str, ingress: &str, path: &str, parsed: Operation) -> bool {
        self.hop == 1
            && self.operation == parsed
            && parsed.media() == (path == FORWARD_PATH)
            && self.authority.valid()
            && self.authority.owner_node_id == node
            && self.ingress.valid()
            && self.ingress.node_id == ingress
            && (!self.authority.cleanup_only
                || matches!(parsed, Operation::Status | Operation::End))
            && (parsed == Operation::End
                || (parsed == Operation::Status && self.authority.cleanup_only))
                == self.ingress.registration_sequence.is_none()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FreshRequest {
    path: String,
    canonical_body: String,
    operation: Operation,
    ingress: ForwardIngress,
    authority: FreshAuthority,
    remaining_ms: u32,
    hop: u8,
    /// As [`ForwardRequest::receiver_start_refusal`], for a refusal the
    /// owner answers while preparing, before any assignment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receiver_start_refusal: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ForwardCustody {
    pub ingress: ForwardIngress,
    pub action: CustodyAction,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum CustodyAction {
    Register,
    Ack { receipt: DriverClosureReceipt },
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(test, derive(Debug))]
#[serde(rename_all = "snake_case")]
pub(super) enum CustodyReply {
    Registered,
    Acknowledged,
    ReconciledClosed,
    NeverRegistered,
    Unresolved,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CustodyRequest {
    authority: ForwardAuthority,
    custody: ForwardCustody,
    remaining_ms: u32,
    hop: u8,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlReply {
    status: u16,
    headers: Vec<(String, String)>,
    body_hex: String,
}

struct HeldObligation {
    authority: ForwardAuthority,
    ingress: ForwardIngress,
    obligation: CapturedIngressObligation,
    registered: AtomicBool,
    monitored: AtomicBool,
}
#[derive(Clone)]
struct FreshPin {
    principal: PlaybackPrincipal,
    request: Uuid,
    reference: SourcePlaybackTarget,
    body_hash: [u8; 32],
    recipe: Vec<u8>,
    public_recipe_hash: [u8; 32],
    candidate: String,
    registry_boot: Option<Uuid>,
    credential_hash: String,
}
struct RegistrationCoordinator {
    owner_identity: String,
    gate: std::sync::Weak<super::ingress::RegistrationGate>,
}
#[derive(Clone, Default)]
pub(super) struct ForwardingRegistry {
    held: Arc<Mutex<Vec<Arc<HeldObligation>>>>,
    fresh: Arc<Mutex<Vec<FreshPin>>>,
    registration_gates: Arc<Mutex<Vec<RegistrationCoordinator>>>,
}
impl ForwardingRegistry {
    fn registration_gate(
        &self,
        owner_identity: &str,
    ) -> Result<Arc<super::ingress::RegistrationGate>, ApiError> {
        let mut gates = self
            .registration_gates
            .lock()
            .expect("Source registration coordinators");
        gates.retain(|entry| entry.gate.strong_count() != 0);
        if let Some(gate) = gates
            .iter()
            .find(|entry| entry.owner_identity == owner_identity)
            .and_then(|entry| entry.gate.upgrade())
        {
            return Ok(gate);
        }
        if gates.len() >= HELD_MAX {
            return Err(unavailable());
        }
        let gate = Arc::new(super::ingress::RegistrationGate::default());
        gates.push(RegistrationCoordinator {
            owner_identity: owner_identity.to_owned(),
            gate: Arc::downgrade(&gate),
        });
        Ok(gate)
    }
    pub(super) fn pinned_recipe(
        &self,
        hash: &str,
        viewer: &str,
        input: &super::SourceStartInput,
    ) -> Result<Option<Vec<u8>>, ApiError> {
        let public = super::receiver_presentation::public_recipe_hash(&input.canonical_recipe)?;
        Ok(self
            .fresh
            .lock()
            .expect("Source candidate pins")
            .iter()
            .find(|pin| {
                let PlaybackPrincipal::Sharing { viewer_key, .. } = &pin.principal else {
                    return false;
                };
                pin.credential_hash == hash
                    && viewer_key.as_str() == viewer
                    && pin.request == input.request_id
                    && pin.reference == input.reference
                    && pin.public_recipe_hash == public
            })
            .map(|pin| pin.recipe.clone()))
    }
    fn pin(&self, authority: &mut FreshAuthority, body: &[u8]) -> Result<(), ApiError> {
        use sha2::Digest;
        let body_hash: [u8; 32] = sha2::Sha256::digest(body).into();
        let mut pins = self.fresh.lock().expect("Source forwarding candidate pins");
        if let Some(pin) = pins
            .iter()
            .find(|pin| pin.principal == authority.principal && pin.request == authority.request_id)
        {
            if pin.reference != authority.reference || pin.body_hash != body_hash {
                return Err(SourceStartFailure::Conflict.response());
            }
            authority.candidate_node_id.clone_from(&pin.candidate);
            authority.expected_registry_boot = pin.registry_boot;
        } else {
            if pins.len() >= HELD_MAX {
                return Err(unavailable());
            }
            pins.push(FreshPin {
                principal: authority.principal.clone(),
                request: authority.request_id,
                reference: authority.reference.clone(),
                body_hash,
                recipe: body.to_vec(),
                public_recipe_hash: super::receiver_presentation::public_recipe_hash(body)?,
                candidate: authority.candidate_node_id.clone(),
                registry_boot: authority.expected_registry_boot,
                credential_hash: authority.credential_hash.clone(),
            });
        }
        Ok(())
    }
    pub(super) fn pending_candidate(
        &self,
        principal: &PlaybackPrincipal,
        request: Uuid,
        reference: &SourcePlaybackTarget,
        canonical_recipe: &[u8],
    ) -> Option<(String, Option<Uuid>)> {
        use sha2::Digest;
        let body_hash: [u8; 32] = sha2::Sha256::digest(canonical_recipe).into();
        self.fresh
            .lock()
            .expect("Source forwarding candidate pins")
            .iter()
            .find(|pin| {
                &pin.principal == principal
                    && pin.request == request
                    && &pin.reference == reference
                    && pin.body_hash == body_hash
            })
            .map(|pin| (pin.candidate.clone(), pin.registry_boot))
    }
    pub(super) fn pending_cleanup_route(
        &self,
        hash: &str,
        viewer: &str,
        request: Uuid,
        reference: &SourcePlaybackTarget,
        canonical_recipe: &[u8],
    ) -> Option<(PlaybackPrincipal, String, Uuid)> {
        use sha2::Digest;
        let body_hash: [u8; 32] = sha2::Sha256::digest(canonical_recipe).into();
        self.fresh
            .lock()
            .expect("Source candidate pins")
            .iter()
            .find_map(|pin| {
                let PlaybackPrincipal::Sharing { viewer_key, .. } = &pin.principal else {
                    return None;
                };
                (pin.credential_hash == hash
                    && viewer_key.as_str() == viewer
                    && pin.request == request
                    && &pin.reference == reference
                    && pin.body_hash == body_hash)
                    .then(|| {
                        pin.registry_boot
                            .map(|boot| (pin.principal.clone(), pin.candidate.clone(), boot))
                    })
                    .flatten()
            })
    }
    fn unpin_unassigned_retarget(&self, authority: &FreshAuthority, recipe: &[u8]) -> bool {
        use sha2::Digest;
        let body_hash: [u8; 32] = sha2::Sha256::digest(recipe).into();
        let mut pins = self.fresh.lock().expect("Source forwarding candidate pins");
        let Some(at) = pins.iter().position(|pin| {
            pin.principal == authority.principal
                && pin.request == authority.request_id
                && pin.reference == authority.reference
                && pin.body_hash == body_hash
                && pin.candidate == authority.candidate_node_id
                && pin.registry_boot == authority.expected_registry_boot
        }) else {
            return false;
        };
        pins.remove(at);
        true
    }
    fn unpin_assigned(&self, authority: &FreshAuthority) {
        self.unpin_request(&authority.principal, authority.request_id);
    }
    #[cfg(test)]
    pub(super) fn pin_fixture(&self, mut authority: FreshAuthority, recipe: &[u8]) {
        assert!(self.pin(&mut authority, recipe).is_ok(), "fixture pin");
    }
    pub(super) fn unpin_request(&self, principal: &PlaybackPrincipal, request: Uuid) {
        self.fresh
            .lock()
            .expect("Source forwarding candidate pins")
            .retain(|pin| &pin.principal != principal || pin.request != request);
    }
    fn remove(&self, held: &Arc<HeldObligation>) {
        self.held
            .lock()
            .expect("Source outer obligations")
            .retain(|entry| !Arc::ptr_eq(entry, held));
    }
}
fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
fn valid_node(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}
fn valid_uuid(value: Uuid) -> bool {
    !value.is_nil() && value.get_version_num() == 4
}
fn remaining(deadline: Instant) -> Result<u32, ApiError> {
    u32::try_from(
        deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(super::live_refusal_retry)?
            .as_millis(),
    )
    .ok()
    .filter(|value| *value > 100)
    .ok_or_else(super::live_refusal_retry)
}
fn received_deadline(remaining_ms: u32, budget: Duration) -> Result<Instant, ApiError> {
    if remaining_ms <= 100 || u128::from(remaining_ms) > budget.as_millis() {
        return Err(unavailable());
    }
    Ok(Instant::now() + Duration::from_millis(u64::from(remaining_ms - 100)))
}
fn wire<T: Serialize>(value: &T) -> Result<Vec<u8>, ApiError> {
    serde_json::to_vec(value)
        .ok()
        .filter(|body| body.len() <= MAX_WIRE_BYTES)
        .ok_or_else(invalid)
}
/// A call the owner answers without registering the connection it came on.
async fn bounded<T: Serialize>(
    state: &AppState,
    owner: &str,
    path: &'static str,
    value: &T,
    deadline: Instant,
) -> Result<crate::http::peer_transport::PeerResponse, ApiError> {
    bounded_for(state, owner, None, path, value, deadline).await
}
// Only a deadline is retry evidence. Authentication failures and
// affirmative authority refusals must retain their original classification.
fn forwarding_failure(error: crate::http::peer_transport::PeerTransportError) -> ApiError {
    match error {
        crate::http::peer_transport::PeerTransportError::TimedOut => super::live_refusal_retry(),
        _ => unavailable(),
    }
}
async fn bounded_for<T: Serialize>(
    state: &AppState,
    owner: &str,
    custody: Option<Uuid>,
    path: &'static str,
    value: &T,
    deadline: Instant,
) -> Result<crate::http::peer_transport::PeerResponse, ApiError> {
    state
        .media_sessions
        .source_forward_bounded(
            owner,
            custody,
            path,
            wire(value)?,
            tokio::time::Instant::from_std(deadline),
        )
        .await
        .map_err(|_error| {
            #[cfg(test)]
            eprintln!(
                "Source forwarding RPC {path} transport refused: {}",
                match _error {
                    crate::http::peer_transport::PeerTransportError::Unreachable => "unreachable",
                    crate::http::peer_transport::PeerTransportError::LocalUnavailable =>
                        "local_unavailable",
                    crate::http::peer_transport::PeerTransportError::AuthenticationRefused(_) =>
                        "refused",
                    crate::http::peer_transport::PeerTransportError::UnauthenticatedStatus(_) =>
                        "http_error",
                    crate::http::peer_transport::PeerTransportError::TimedOut => "timed_out",
                    crate::http::peer_transport::PeerTransportError::InvalidResponse =>
                        "invalid_response",
                }
            );
            forwarding_failure(_error)
        })
}
// The owner subtracts a member transit reserve, then needs another
// reserve to sign its answer. Refuse before creating a fresh obligation
// when the request cannot possibly cover both.
fn custody_remaining(deadline: Instant) -> Result<u32, ApiError> {
    let ms = remaining(deadline)?;
    if u128::from(ms) <= (budget::TRANSIT * 2).as_millis() {
        return Err(super::live_refusal_retry());
    }
    Ok(ms)
}

async fn custody(
    state: &AppState,
    held: &HeldObligation,
    action: CustodyAction,
    deadline: Instant,
) -> Result<CustodyReply, ApiError> {
    let path = if matches!(action, CustodyAction::Register) {
        REGISTER_PATH
    } else {
        ACK_PATH
    };
    let request = CustodyRequest {
        authority: held.authority.clone(),
        custody: ForwardCustody {
            ingress: held.ingress.clone(),
            action,
        },
        remaining_ms: custody_remaining(deadline)?,
        hop: 1,
    };
    let response = bounded(
        state,
        &held.authority.owner_node_id,
        path,
        &request,
        deadline,
    )
    .await?;
    // bounded() has verified this member's exact response, including
    // the status and body. An unsigned 503 never reaches this branch.
    if response.status == StatusCode::SERVICE_UNAVAILABLE
        && matches!(
            serde_json::from_slice(&response.body),
            Ok(CustodyReply::Unresolved)
        )
    {
        #[cfg(test)]
        state
            .source_http_starts
            .signed_custody_retries
            .fetch_add(1, Ordering::Relaxed);
        return Err(super::live_refusal_retry());
    }
    if !response.status.is_success() {
        return Err(unavailable());
    }
    serde_json::from_slice(&response.body).map_err(|_| unavailable())
}
/// The production ACK of the registered driver carrying `incarnation`: it
/// resolves once that driver actually closed and `acknowledge` (from its
/// connection monitor, or `reconcile_closed`) removed the obligation, which
/// it does only after the owner answered Acknowledged or ReconciledClosed.
/// Tests observe this ACK rather than send another for the same receipt,
/// which would race a second settlement at the owner.
#[cfg(test)]
pub(super) fn test_monitored_ack<'a>(
    state: &'a AppState,
    incarnation: Uuid,
    ledger: &plurx_core::sharing_ingress_custody::IngressCustodyState,
) -> impl std::future::Future<Output = (DriverClosureReceipt, ForwardIngress)> + 'a {
    let registry = &state.source_http_starts.forwarding;
    let held = registry
        .held
        .lock()
        .expect("actual outer registration")
        .iter()
        // A later request can hold another obligation for this incarnation.
        // Select the exact driver registered in the original owner ledger.
        .filter(|held| {
            held.authority.incarnation_id == incarnation && held.registered.load(Ordering::Acquire)
        })
        .find(|held| {
            super::ingress::registration(&held.ingress)
                .is_ok_and(|registration| ledger.open().any(|slot| slot == &registration))
        })
        .cloned()
        .expect("the live driver has an exact registered ledger slot");
    async move {
        let receipt = held.obligation.joined().await;
        while registry
            .held
            .lock()
            .expect("actual outer registration")
            .iter()
            .any(|entry| Arc::ptr_eq(entry, &held))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        (receipt, held.ingress.clone())
    }
}

async fn acknowledge(
    state: &AppState,
    registry: &ForwardingRegistry,
    held: &Arc<HeldObligation>,
    deadline: Instant,
) -> Result<(), ApiError> {
    let receipt = tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        held.obligation.joined(),
    )
    .await
    .map_err(|_| unavailable())?;
    // Another exact Register may have completed after this monitor observed
    // registered=false. A missing pending reservation is never failure/closure
    // proof; the authenticated durable Ack below resolves the actual state.
    let guard = if held.registered.load(Ordering::Acquire) {
        None
    } else {
        tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            state
                .sharing
                .accepted_drivers
                .reconcile_guard(&held.obligation),
        )
        .await
        .map_err(|_| unavailable())?
        .ok()
    };
    match custody(
        state,
        held,
        CustodyAction::Ack {
            receipt: receipt.clone(),
        },
        deadline,
    )
    .await?
    {
        CustodyReply::Acknowledged | CustodyReply::ReconciledClosed => held
            .obligation
            .release_after_ack(&receipt)
            .map_err(|_| unavailable())?,
        CustodyReply::NeverRegistered => held
            .obligation
            .release_refused_registration()
            .map_err(|_| unavailable())?,
        _ => return Err(unavailable()),
    }
    if let Some(guard) = guard {
        guard.complete();
    }
    registry.remove(held);
    Ok(())
}
async fn reconcile_closed(state: &AppState, owner_identity: Option<&str>, deadline: Instant) {
    let registry = &state.source_http_starts.forwarding;
    // Exact retry/End repairs only its retained principal. Cross-principal
    // reclamation is admission/cache maintenance, never a per-segment sweep.
    // Only joined observers identify closure; missing rows/timeouts do not.
    let closed: Vec<_> = registry
        .held
        .lock()
        .expect("Source outer obligations")
        .iter()
        .filter(|held| owner_identity.is_none_or(|owner| held.authority.owner_identity == owner))
        .filter(|held| held.obligation.joined().now_or_never().is_some())
        .take(8)
        .cloned()
        .collect();
    for held in closed {
        if remaining(deadline).is_err() {
            break;
        }
        if acknowledge(state, registry, &held, deadline).await.is_err() {
            let mut entries = registry.held.lock().expect("Source outer obligations");
            if let Some(index) = entries.iter().position(|entry| Arc::ptr_eq(entry, &held)) {
                let retry = entries.remove(index);
                entries.push(retry);
            }
        }
    }
}

fn monitor(
    state: &AppState,
    connection: &crate::SharingConnectionCancellation,
    held: &Arc<HeldObligation>,
) -> Result<(), ApiError> {
    if held.monitored.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    let state = state.clone();
    let held_copy = Arc::clone(held);
    let registry = state.source_http_starts.forwarding.clone();
    if connection
        .monitor(async move {
            let _receipt = held_copy.obligation.joined().await;
            if acknowledge(
                &state,
                &registry,
                &held_copy,
                Instant::now() + Duration::from_secs(9),
            )
            .await
            .is_err()
            {
                held_copy.monitored.store(false, Ordering::Release);
            }
        })
        .is_err()
    {
        held.monitored.store(false, Ordering::Release);
        return Err(unavailable());
    }
    Ok(())
}
async fn capture_driver(
    state: &AppState,
    connection: &crate::SharingConnectionCancellation,
    owner: &str,
    deadline: Instant,
) -> Result<crate::sharing_connection_custody::CapturedDriver, ApiError> {
    match state.sharing.accepted_drivers.capture(connection, owner) {
        Ok(driver) => Ok(driver),
        Err(()) => {
            // Capture can hit the physical registry's retained bound before
            // the held-cache admission check. Reclaim only actually closed,
            // durably acknowledged obligations, then retry capture once.
            reconcile_closed(
                state,
                None,
                deadline.min(Instant::now() + Duration::from_secs(1)),
            )
            .await;
            state
                .sharing
                .accepted_drivers
                .capture(connection, owner)
                .map_err(|_| unavailable())
        }
    }
}

async fn register(
    state: &AppState,
    authority: &ForwardAuthority,
    connection: &crate::SharingConnectionCancellation,
    deadline: Instant,
) -> Result<ForwardIngress, ApiError> {
    let registry = &state.source_http_starts.forwarding;
    // Only one known registration per retained principal runs on this ingress.
    // An unknown exchange leaves its common pending fence intact after this
    // coordinator releases; a different driver cannot adopt that reservation.
    let registration_gate = registry.registration_gate(authority.owner_identity())?;
    let _registration = registration_gate.acquire(deadline).await?;
    let driver = capture_driver(state, connection, &authority.owner_node_id, deadline).await?;
    let existing = registry
        .held
        .lock()
        .expect("Source outer obligations")
        .iter()
        .find(|entry| {
            entry.authority.owner_identity == authority.owner_identity
                && entry.ingress.driver == *driver.id()
        })
        .cloned();
    let (held, guard) = if let Some(held) = existing {
        if held.registered.load(Ordering::Acquire) {
            monitor(state, connection, &held)?;
            return Ok(held.ingress.clone());
        }
        let guard = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            state
                .sharing
                .accepted_drivers
                .reconcile_guard(&held.obligation),
        )
        .await
        .map_err(|_| super::live_refusal_retry())?
        .map_err(|_| unavailable())?;
        (held, guard)
    } else {
        // The common per-principal pending fence refuses an open unknown
        // registration. Event-driven closed-driver reconciliation runs at the
        // route boundary; no new driver or timeout proves old closure.
        reconcile_closed(
            state,
            Some(authority.owner_identity()),
            deadline.min(Instant::now() + Duration::from_secs(1)),
        )
        .await;
        let needs_capacity = registry
            .held
            .lock()
            .expect("Source outer obligations")
            .len()
            >= HELD_MAX;
        if needs_capacity {
            reconcile_closed(
                state,
                None,
                deadline.min(Instant::now() + Duration::from_secs(1)),
            )
            .await;
        }
        let mut guard = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            state.sharing.accepted_drivers.registration_guard(),
        )
        .await
        .map_err(|_| super::live_refusal_retry())?
        .map_err(|_| unavailable())?;
        let mut entries = registry.held.lock().expect("Source outer obligations");
        if entries.len() >= HELD_MAX {
            return Err(unavailable());
        }
        custody_remaining(deadline)?;
        let obligation = driver
            .prepare_obligation(
                &mut guard,
                "source",
                authority.incarnation_id,
                authority.owner_identity(),
            )
            .map_err(|_| unavailable())?;
        let held = Arc::new(HeldObligation {
            authority: authority.clone(),
            ingress: ForwardIngress {
                node_id: state.node_id.clone(),
                driver: driver.id().clone(),
                registration_sequence: Some(obligation.registration_sequence()),
            },
            obligation,
            registered: AtomicBool::new(false),
            monitored: AtomicBool::new(false),
        });
        entries.push(Arc::clone(&held));
        (held, guard)
    };
    monitor(state, connection, &held)?;
    let reply = custody(state, &held, CustodyAction::Register, deadline).await?;
    #[cfg(test)]
    eprintln!(
        "Source forwarding custody Register reply={}",
        match &reply {
            CustodyReply::Registered => "registered",
            CustodyReply::Acknowledged => "acknowledged",
            CustodyReply::NeverRegistered => "never_registered",
            CustodyReply::Unresolved => "unresolved",
            CustodyReply::ReconciledClosed => "reconciled_closed",
        }
    );
    match reply {
        CustodyReply::Registered => {
            held.registered.store(true, Ordering::Release);
            guard.complete();
            Ok(held.ingress.clone())
        }
        CustodyReply::NeverRegistered => {
            held.obligation
                .release_refused_registration()
                .map_err(|_| unavailable())?;
            guard.complete();
            registry.remove(&held);
            Err(unavailable())
        }
        _ => Err(unavailable()), // Lost/unknown answer retains exact reservation.
    }
}

fn end_to_end(headers: &HeaderMap) -> HeaderMap {
    let nominated: Vec<_> = headers
        .get_all(axum::http::header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|value| value.trim().to_ascii_lowercase())
        .collect();
    let mut result = HeaderMap::new();
    for (name, value) in headers {
        if !matches!(
            name.as_str(),
            "connection"
                | "keep-alive"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
                | "x-plurx-response-signature"
        ) && !nominated.iter().any(|excluded| excluded == name.as_str())
        {
            result.append(name.clone(), value.clone());
        }
    }
    result
}
// Only a signed exact-target control response may retire routing cache state.
// This produces no admission, driver closure, or principal settlement proof.
fn settled_cleanup_reply(authority: &FreshAuthority, body: &[u8]) -> bool {
    let Ok(reply) = serde_json::from_slice::<ControlReply>(body) else {
        return false;
    };
    if !(200..300).contains(&reply.status) {
        return false;
    }
    let Ok(bytes) = hex::decode(reply.body_hex) else {
        return false;
    };
    if bytes.len() > 24 * 1024 {
        return false;
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    value.get("settled").and_then(serde_json::Value::as_bool) == Some(true)
        && value.get("state").and_then(serde_json::Value::as_str) == Some("settled")
        && value.get("reference").is_some_and(|actual| {
            serde_json::to_value(&authority.reference).is_ok_and(|expected| *actual == expected)
        })
        && value.get("request_id").and_then(serde_json::Value::as_str)
            == Some(authority.request_id.to_string().as_str())
        && ["incarnation_id", "confirmation_id"]
            .into_iter()
            .all(|field| {
                value
                    .get(field)
                    .and_then(serde_json::Value::as_str)
                    .and_then(|raw| Uuid::parse_str(raw).ok())
                    .is_some_and(valid_uuid)
            })
}
// Only an authenticated response to this exact fresh PREPARE can reach the
// remote caller. The code is emitted solely by the atomic no-claim result;
// generic conflicts and unknown replies never authorize another candidate.
fn is_unassigned_retarget(body: &[u8]) -> bool {
    let Ok(reply) = serde_json::from_slice::<ControlReply>(body) else {
        return false;
    };
    if reply.status != StatusCode::CONFLICT.as_u16() {
        return false;
    }
    let Ok(bytes) = hex::decode(reply.body_hex) else {
        return false;
    };
    if bytes.len() > 24 * 1024 {
        return false;
    }
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .is_some_and(|value| {
            value.get("code").and_then(serde_json::Value::as_str)
                == Some("sharing_start_relocate_unassigned")
        })
}

// This field travels inside the authenticated member reply only. It never
// comes from an inbound request or crosses the external peer boundary.
const OWNER_TERMINAL: &str = "x-plurx-member-status-terminal";

fn decode_control(body: &[u8]) -> Result<Response, ApiError> {
    let reply: ControlReply = serde_json::from_slice(body).map_err(|_| unavailable())?;
    let status = StatusCode::from_u16(reply.status).map_err(|_| unavailable())?;
    let bytes = hex::decode(reply.body_hex).map_err(|_| unavailable())?;
    if bytes.len() > 24 * 1024 || reply.headers.len() > 64 {
        return Err(unavailable());
    }
    let code = if status.is_client_error() || status.is_server_error() {
        serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|body| {
                let code = body.get("code")?.as_str()?;
                // The remote reply body is authenticated but does not define
                // the local metric's label vocabulary.
                super::SOURCE_START_REFUSAL_CODES
                    .iter()
                    .copied()
                    .chain([
                        "copy_hevc_inspection_failed",
                        "copy_init_contract_changed",
                        "sharing_authority_unavailable",
                        "sharing_body_authority_unavailable",
                        "sharing_body_capacity",
                        "sharing_source_not_prepared",
                        "sharing_source_retry",
                        "sharing_start_capacity",
                        "sharing_start_conflict",
                        "sharing_start_deadline",
                        "sharing_start_relocate_unassigned",
                        "sharing_start_unavailable",
                        "sharing_start_unresolved",
                        "sharing_transport_authority_unavailable",
                        "source_rescan_required",
                        "startup_timeout",
                    ])
                    .find(|known| *known == code)
            })
    } else {
        None
    };
    // Older members have no marker. Their settled receipt is positive
    // evidence, while an unresolved cleanup body alone proves nothing.
    let cleanup = (status == StatusCode::OK)
        .then(|| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .flatten()
        .filter(|v| v.get("incarnation_id").is_some() && v.get("confirmation_id").is_none());
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = status;
    if let Some(facts) = cleanup {
        use crate::sharing_client::persistence::Terminal;
        let marker = reply
            .headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(OWNER_TERMINAL))
            .map(|(_, v)| v.as_str());
        match (facts["state"].as_str(), marker) {
            (Some("settled" | "unresolved"), Some("superseded")) => {
                response.extensions_mut().insert(Terminal::Superseded);
            }
            (Some("settled"), _) | (Some("unresolved"), Some("ended")) => {
                response.extensions_mut().insert(Terminal::Ended);
            }
            (Some("unresolved"), _) => {
                response
                    .extensions_mut()
                    .insert(crate::http::sharing::answer::UnresolvedStatus);
            }
            _ => {}
        }
    }
    if let Some(code) = code {
        response
            .extensions_mut()
            .insert(crate::http::error::ApiErrorCode::new(code));
    }
    for (name, value) in reply.headers {
        if name.eq_ignore_ascii_case(OWNER_TERMINAL) {
            continue;
        }
        let name = axum::http::HeaderName::try_from(name).map_err(|_| unavailable())?;
        let value = axum::http::HeaderValue::try_from(value).map_err(|_| unavailable())?;
        response.headers_mut().append(name, value);
    }
    *response.headers_mut() = end_to_end(response.headers());
    Ok(response)
}
fn stream_response(
    response: reqwest::Response,
    permit: tokio::sync::OwnedSemaphorePermit,
    deadline: Instant,
) -> Result<Response, ApiError> {
    use plurxd_app::sharing_client::{relay_body, BodyBounds};
    // This pool limits concurrent opens. The accepted writer and the Source
    // response guard retain actual custody through the final byte.
    drop(permit);
    let status = StatusCode::from_u16(response.status().as_u16()).map_err(|_| unavailable())?;
    let headers = end_to_end(response.headers());
    let mut response = Response::new(relay_body(
        Body::from_stream(response.bytes_stream()),
        BodyBounds {
            head_deadline: deadline.into(),
            idle: crate::media_sessions::MEDIA_BODY_NO_PROGRESS_TIMEOUT,
        },
        |_| {},
    ));
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    Ok(response)
}
pub(super) async fn route_to_owner(
    State(state): State<AppState>,
    request: Request<Body>,
    next: Next,
) -> Response {
    if request
        .extensions()
        .get::<ForwardAuthentication>()
        .is_some()
    {
        return next.run(request).await;
    }
    let mut trace = RefusalTrace::new("ingress.request");
    let mut request = request;
    let timed = matches!(
        request.uri().path().rsplit('/').next(),
        Some("resources" | "direct" | "status" | "vod-status" | "control")
    );
    let clock = timed
        .then(|| Budget::source(request.headers(), request.extensions()))
        .flatten();
    let result = if let Some(clock) = clock {
        if clock.work() <= Instant::now() {
            return super::live_refusal_retry().into_response();
        }
        request.extensions_mut().insert(clock);
        tokio::time::timeout_at(clock.0.into(), route(state, request, next, &mut trace))
            .await
            .unwrap_or_else(|_| Err(super::live_refusal_retry()))
    } else {
        route(state, request, next, &mut trace).await
    };
    let stage = trace.stage;
    let mut response = match result {
        Ok(response) => response,
        Err(error) => trace.refuse(INGRESS_ROUTE, error),
    };
    if (response.status().is_client_error() || response.status().is_server_error())
        && response
            .extensions()
            .get::<super::SourceStartStage>()
            .is_none()
    {
        response
            .extensions_mut()
            .insert(super::SourceStartStage(stage));
    }
    response
}
async fn route(
    state: AppState,
    request: Request<Body>,
    next: Next,
    trace: &mut RefusalTrace,
) -> Result<Response, ApiError> {
    let began = Instant::now();
    let (parts, body) = request.into_parts();
    // Mint one absolute answer clock before body reads or discovery. Local
    // fall-through receives this same clock, never a fresh header allowance.
    let clock = super::SourceStartClock::new(&parts.headers);
    if parts.method != axum::http::Method::POST || parts.uri.query().is_some() {
        return Err(invalid());
    }
    let path = parts.uri.path().to_owned();
    let bytes = axum::body::to_bytes(body, MAX_PUBLIC_BODY)
        .await
        .map_err(|_| invalid())?;
    trace.at("ingress.operation");
    let op = operation(&path, &bytes)?;
    trace.operation = Some(op);
    let clocked = op == Operation::Start && clock.clocked();
    trace.at("ingress.credit");
    let permit = credit(op)?;
    let deadline = began + op.budget();
    let deadline = parts
        .extensions
        .get::<Budget>()
        .map_or(deadline, |clock| deadline.min(clock.work()));
    // One capability read per Start, reused by PREPARE and CONTROL.
    let mut start_refusal_known: Option<(String, Option<String>)> = None;
    let headers = SourceHeaders::from(parts.headers.clone());
    trace.at("ingress.connection");
    let connection = parts
        .extensions
        .get::<crate::SharingConnectionCancellation>()
        .cloned()
        .ok_or_else(unavailable)?;
    trace.at("ingress.effective_recipe");
    let bytes = super::ingress::receiver_effective_body(&state, &headers, &path, &bytes).await?;
    // Retargeting retains this operation's original deadline and request body.
    // Only an affirmative pre-claim refusal may enter another iteration.
    loop {
        trace.at("ingress.route_resolution");
        let route = tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), async {
            #[cfg(test)]
            state.source_http_starts.discovery_pause.hold().await;
            super::resolve_forward_route(&state, &headers, &path, &bytes, &connection, deadline)
                .await
        });
        // Discovery reads routing/locality only. Its filesystem inspections are
        // already owned by the accepted driver's monitors; dropping this waiter
        // cannot drop a Start dispatch, registration or physical cleanup debt.
        let route = if clocked {
            clock.answer(route).await?
        } else {
            route.await
        }
        .map_err(|_| {
            #[cfg(test)]
            eprintln!("Source forwarding route resolution timed out");
            super::live_refusal_retry()
        })?
        .inspect_err(|_error| {
            #[cfg(test)]
            eprintln!("Source forwarding route resolution refused");
        })?;
        #[cfg(test)]
        eprintln!("Source forwarding route resolution succeeded");
        if matches!(route, ForwardRoute::Unadmitted) {
            // No owner exists to forward to. Settling here needs none: the
            // Store decides this End against any claim still on its way.
            trace.at("ingress.unadmitted_end");
            return super::end_unadmitted(&state, &headers, &path, &bytes, deadline).await;
        }
        if matches!(route, ForwardRoute::Local) {
            trace.at("ingress.local_retarget");
            // Every local attempt, including a retarget, carries the one
            // ingress clock minted above, never a fresh header allowance.
            let mut local = parts.clone();
            if op == Operation::Start {
                local.extensions.insert(clock.clone());
            }
            let response = next
                .clone()
                .run(Request::from_parts(local, Body::from(bytes.clone())))
                .await;
            if op == Operation::Start && response.status() == StatusCode::CONFLICT {
                let stage = response
                    .extensions()
                    .get::<super::SourceStartStage>()
                    .copied();
                let code = response
                    .extensions()
                    .get::<crate::http::error::ApiErrorCode>()
                    .copied();
                let control = pack_control(response, deadline).await?;
                if is_unassigned_retarget(&control) {
                    remaining(deadline)?;
                    continue;
                }
                let mut response = decode_control(&control)?;
                if let Some(stage) = stage {
                    response.extensions_mut().insert(stage);
                }
                if let Some(code) = code {
                    response.extensions_mut().insert(code);
                }
                return Ok(response);
            }
            return Ok(response);
        }
        // A member envelope never carries the sharing bearer credential or public
        // headers. The untouched complete recipe remains in the original body.
        let canonical_body = String::from_utf8(bytes.to_vec()).map_err(|_| invalid())?;
        // Forwarded preparation keeps its own work deadline; all answer waits
        // below use the original ingress clock minted before discovery.
        trace.at("ingress.remote_operation");
        if !remote_operation_allowed(&route, op) {
            return Err(unavailable());
        }
        #[cfg(test)]
        eprintln!(
            "Source forwarding route resolved: {}",
            match &route {
                ForwardRoute::Fresh(_) => "fresh",
                ForwardRoute::Pending(_) => "pending",
                ForwardRoute::Retained(_) => "retained",
                ForwardRoute::Local => "local",
                ForwardRoute::Unadmitted => "unadmitted",
            }
        );
        let fresh_choice = matches!(&route, ForwardRoute::Fresh(_));
        let authority = match route {
            ForwardRoute::Retained(authority) => *authority,
            ForwardRoute::Fresh(mut fresh) | ForwardRoute::Pending(mut fresh) => {
                if !fresh_choice && fresh.expected_registry_boot.is_none() {
                    return Err(unavailable());
                }
                if !matches!(op, Operation::Start | Operation::Status | Operation::End) {
                    return Err(unavailable());
                }
                trace.request_id = Some(fresh.request_id);
                if fresh_choice {
                    trace.at("ingress.candidate_pin");
                    state
                        .source_http_starts
                        .forwarding
                        .pin(&mut fresh, &routing_recipe(&path, &bytes)?)?;
                }
                trace.at("ingress.prepare_driver");
                let driver =
                    capture_driver(&state, &connection, &fresh.candidate_node_id, deadline).await?;
                trace.at("ingress.prepare");
                let receiver_start_refusal = start_refusal_field(
                    &state,
                    &parts.headers,
                    op,
                    &fresh.candidate_node_id,
                    deadline,
                    &mut start_refusal_known,
                )
                .await;
                let prepare = FreshRequest {
                    path: path.clone(),
                    canonical_body: canonical_body.clone(),
                    operation: op,
                    ingress: ForwardIngress {
                        node_id: state.node_id.clone(),
                        driver: driver.id().clone(),
                        registration_sequence: None,
                    },
                    authority: (*fresh).clone(),
                    remaining_ms: remaining(deadline)?,
                    hop: 1,
                    receiver_start_refusal,
                };
                let prepared = bounded(
                    &state,
                    &fresh.candidate_node_id,
                    PREPARE_PATH,
                    &prepare,
                    deadline,
                );
                let prepared = if clocked {
                    clock.answer(prepared).await??
                } else {
                    prepared.await?
                };
                #[cfg(test)]
                eprintln!(
                    "Source forwarding prepare reply status={} bytes={}",
                    prepared.status,
                    prepared.body.len()
                );
                trace.at("ingress.prepare_reply");
                if fresh_choice
                    && op == Operation::Start
                    && prepared.status == StatusCode::CONFLICT
                    && is_unassigned_retarget(&prepared.body)
                {
                    if !state
                        .source_http_starts
                        .forwarding
                        .unpin_unassigned_retarget(&fresh, &routing_recipe(&path, &bytes)?)
                    {
                        return Err(unavailable());
                    }
                    remaining(deadline)?;
                    continue;
                }
                if op != Operation::Start || !prepared.status.is_success() {
                    let response = decode_control(&prepared.body)?;
                    if op == Operation::End
                        && prepared.status.is_success()
                        && settled_cleanup_reply(&fresh, &prepared.body)
                    {
                        state.source_http_starts.forwarding.unpin_assigned(&fresh);
                    }
                    return Ok(response);
                }
                let assigned: ForwardAuthority =
                    serde_json::from_slice(&prepared.body).map_err(|_| unavailable())?;
                if assigned.owner_node_id != fresh.candidate_node_id
                    || assigned.principal != fresh.principal
                    || assigned.credential_hash != fresh.credential_hash
                    || assigned.reference != fresh.reference
                    || assigned.request_id != fresh.request_id
                    || fresh
                        .expected_registry_boot
                        .is_some_and(|boot| assigned.expected_registry_boot != boot)
                {
                    return Err(unavailable());
                }
                state.source_http_starts.forwarding.unpin_assigned(&fresh);
                assigned
            }
            ForwardRoute::Local | ForwardRoute::Unadmitted => return Err(unavailable()),
        };
        trace.request_id = Some(authority.request_id);
        trace.at("ingress.assignment");
        if !authority.valid()
            || (authority.cleanup_only && !matches!(op, Operation::Status | Operation::End))
        {
            return Err(unavailable());
        }
        if matches!(op, Operation::Start | Operation::Status | Operation::End) {
            reconcile_closed(
                &state,
                Some(authority.owner_identity()),
                deadline.min(Instant::now() + Duration::from_secs(1)),
            )
            .await;
        }
        #[cfg(test)]
        eprintln!("Source forwarding assignment validated; registering protected ingress");
        trace.at("ingress.register");
        let ingress = if op == Operation::End || (op == Operation::Status && authority.cleanup_only)
        {
            // End never admits another media debt after seal. The actual driver
            // tuple lets the retained End owner recognize its own response cycle.
            let driver =
                capture_driver(&state, &connection, &authority.owner_node_id, deadline).await?;
            ForwardIngress {
                node_id: state.node_id.clone(),
                driver: driver.id().clone(),
                registration_sequence: None,
            }
        } else {
            register(&state, &authority, &connection, deadline).await?
        };
        #[cfg(test)]
        eprintln!("Source forwarding ingress registered; dispatching owner operation");
        trace.at("ingress.owner_dispatch");
        // A Start's refusal names its stage only for a receiver that asked,
        // and only through an owner that decodes the field.
        let receiver_start_refusal = start_refusal_field(
            &state,
            &parts.headers,
            op,
            &authority.owner_node_id,
            deadline,
            &mut start_refusal_known,
        )
        .await;
        // The owner registers the connection of every operation but an End or
        // a cleanup Status, exactly those that carry no registration here.
        let custody = ingress
            .registration_sequence
            .map(|_| authority.incarnation_id);
        let remaining_ms = remaining(deadline)?;
        // Narrow just the next test Status at the actual signed hop. This
        // isolates the owner's reserve from discovery and viewer latency.
        #[cfg(test)]
        let remaining_ms = if op == Operation::Status {
            match state
                .source_http_starts
                .next_status_budget_ms
                .swap(0, Ordering::Relaxed)
            {
                0 => remaining_ms,
                limit => limit.min(remaining_ms),
            }
        } else {
            remaining_ms
        };
        let wire = ForwardRequest {
            path: path.clone(),
            canonical_body,
            operation: op,
            authority: authority.clone(),
            ingress,
            remaining_ms,
            hop: 1,
            receiver_start_refusal,
        };
        if op.media() {
            let response = state
                .media_sessions
                .source_forward_stream(
                    &authority.owner_node_id,
                    authority.incarnation_id,
                    self::wire(&wire)?,
                    tokio::time::Instant::from_std(deadline),
                )
                .await
                .map_err(forwarding_failure)?;
            return stream_response(response, permit, deadline);
        } else {
            let response = bounded_for(
                &state,
                &authority.owner_node_id,
                custody,
                CONTROL_PATH,
                &wire,
                deadline,
            );
            let answered = if clocked {
                clock.answer(response).await.and_then(|inner| inner)
            } else {
                response.await
            };
            let decoded = match answered {
                Ok(response) if response.status.is_success() => decode_control(&response.body),
                Ok(_) => Err(unavailable()),
                Err(error) => Err(error),
            };
            #[cfg(test)]
            if op == Operation::Status
                && decoded.as_ref().is_ok_and(|reply| {
                    reply.status() == StatusCode::SERVICE_UNAVAILABLE
                        && reply
                            .extensions()
                            .get::<crate::http::error::ApiErrorCode>()
                            .is_some_and(|code| {
                                code.code() == crate::sharing_client::SOURCE_LIVE_RETRY_CODE
                            })
                })
            {
                state
                    .source_http_starts
                    .verified_status_retries
                    .fetch_add(1, Ordering::Relaxed);
            }
            if matches!(op, Operation::Start) {
                record_forwarded_start(&authority.owner_node_id, &decoded);
            }
            return decoded;
        }
    }
}

/// Count a Start this ingress forwarded to the source's owner as a
/// `source_forward` outcome: the owner's typed capacity refusal is its
/// admission; a server-class refusal or a missing answer is a failure. A
/// client-class answer (the title is unsupported, a conflict) means the
/// forwarding worked and the owner judged the request, so it is not counted.
fn record_forwarded_start(owner_node_id: &str, decoded: &Result<Response, ApiError>) {
    use crate::cluster_features::{record_peer, Feature, Reason};
    match decoded {
        Ok(response) if response.status().is_success() => {
            record_peer(Feature::SourceForward, Reason::Started, "", owner_node_id);
        }
        Ok(response) => {
            let code = response
                .extensions()
                .get::<crate::http::error::ApiErrorCode>()
                .map(|code| code.code());
            let (reason, detail) = match code {
                Some("sharing_start_capacity" | "sharing_body_capacity") => (
                    Reason::AdmissionRefused,
                    "owner refused the start for capacity".to_owned(),
                ),
                _ if response.status().is_client_error() => return,
                Some(code) => (Reason::Failed, format!("owner refused the start: {code}")),
                None => (
                    Reason::Failed,
                    format!(
                        "owner answered the start with HTTP {}",
                        response.status().as_u16()
                    ),
                ),
            };
            record_peer(Feature::SourceForward, reason, &detail, owner_node_id);
        }
        Err(_) => record_peer(
            Feature::SourceForward,
            Reason::Failed,
            "owner did not answer the start",
            owner_node_id,
        ),
    }
}
/// Before exact authentication the envelope may only shorten a wait.
/// Decode the full wire and validate its operation cap after authentication.
fn member_deadline(hop: &budget::MemberHop, body: &[u8]) -> Result<Instant, ApiError> {
    #[derive(Deserialize)]
    struct Allowance {
        remaining_ms: u32,
    }
    if body.len() > MAX_WIRE_BYTES {
        return Err(invalid());
    }
    let allowance: Allowance = serde_json::from_slice(body).map_err(|_| invalid())?;
    Ok(hop.deadline(allowance.remaining_ms))
}

async fn member_check<T>(
    deadline: Instant,
    check: impl std::future::Future<Output = Result<T, ApiError>>,
) -> Result<T, ApiError> {
    if Instant::now() >= deadline {
        return Err(super::live_refusal_retry());
    }
    let value = tokio::time::timeout_at(deadline.into(), check)
        .await
        .map_err(|_| super::live_refusal_retry())??;
    if Instant::now() >= deadline {
        return Err(super::live_refusal_retry());
    }
    Ok(value)
}

async fn authenticate(
    state: &AppState,
    headers: &HeaderMap,
    path: &'static str,
    body: &[u8],
    deadline: Instant,
) -> Result<plurx_core::cluster::membership_types::InternalPeerAuth, ApiError> {
    let auth = crate::http::peer_transport::exact_auth_from_headers(headers)
        .ok_or(ApiError::Unauthorized)?;
    if body.len() > MAX_WIRE_BYTES {
        return Err(ApiError::Unauthorized);
    }
    member_check(deadline.min(Instant::now() + budget::CONTROL), async {
        #[cfg(test)]
        if path == FORWARD_PATH {
            state.source_http_starts.member_auth_pause.hold().await;
        }
        if !matches!(
            state
                .cluster
                .authentication()
                .authorize_exact_request(&auth, "POST", path, body)
                .await,
            Ok(true)
        ) {
            return Err(ApiError::Unauthorized);
        }
        Ok(auth)
    })
    .await
}
// After exact authentication, all bounded operations finish here, even
// when the work clock expires before an owner response can be packed.
enum MemberAnswer {
    Control(Response),
    Value(Vec<u8>),
}

async fn member_payload(
    path: &'static str,
    deadline: Instant,
    answer: Result<MemberAnswer, ApiError>,
) -> Result<(StatusCode, Vec<u8>), ApiError> {
    let packed = async {
        let body = match answer? {
            MemberAnswer::Control(response) => {
                let refusal = !response.status().is_success();
                let body = pack_control(response, deadline).await?;
                // A real refusal keeps its classification even if very little
                // time remains. PREPARE distinguishes it from an assignment.
                if refusal {
                    return Ok((
                        if path == PREPARE_PATH {
                            StatusCode::CONFLICT
                        } else {
                            StatusCode::OK
                        },
                        body,
                    ));
                }
                body
            }
            MemberAnswer::Value(body) => body,
        };
        remaining(deadline)?;
        Ok((StatusCode::OK, body))
    }
    .await;
    match packed {
        Err(ApiError::TypedRetry {
            code: crate::sharing_client::SOURCE_LIVE_RETRY_CODE,
            ..
        }) => {
            // Only the in-memory typed refusal may be built after expiry.
            // No fresh work clock, owner dispatch, or change of authority.
            let (parts, body) = super::live_refusal_retry().into_response().into_parts();
            let bytes = axum::body::to_bytes(body, 4096)
                .await
                .map_err(|_| unavailable())?;
            match path {
                CONTROL_PATH => Ok((StatusCode::OK, encode_control(parts, bytes)?)),
                PREPARE_PATH => Ok((StatusCode::CONFLICT, encode_control(parts, bytes)?)),
                // A failed location probe cannot advertise a candidate.
                LOCATE_PATH => Ok((StatusCode::SERVICE_UNAVAILABLE, bytes.to_vec())),
                _ => Err(unavailable()),
            }
        }
        other => other,
    }
}

async fn signed_answer(
    state: &AppState,
    auth: &plurx_core::cluster::membership_types::InternalPeerAuth,
    path: &'static str,
    deadline: Instant,
    answer: Result<MemberAnswer, ApiError>,
) -> Result<Response, ApiError> {
    let (status, body) = member_payload(path, deadline, answer).await?;
    signed_member_reply(state, auth, path, status, body)
}

// A timeout has already spent the work allowance. Signing its bounded
// refusal uses the reserved transit time and grants no further work.
fn signed_member_reply(
    state: &AppState,
    auth: &plurx_core::cluster::membership_types::InternalPeerAuth,
    path: &'static str,
    status: StatusCode,
    body: Vec<u8>,
) -> Result<Response, ApiError> {
    if body.len() > MAX_REPLY_BYTES {
        return Err(unavailable());
    }
    let payload = crate::http::peer_transport::signed_response_payload(status.as_u16(), &body);
    let signature = state.cluster.authentication().sign_exact_response(
        &auth.node_id,
        &auth.nonce,
        path,
        &payload,
    );
    let signature = signature.map_err(|_| unavailable())?;
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .header(
            crate::http::peer_transport::RESPONSE_SIGNATURE_HEADER,
            signature,
        )
        .body(Body::from(body))
        .map_err(|_| unavailable())
}
async fn pack_control(response: Response, deadline: Instant) -> Result<Vec<u8>, ApiError> {
    let (parts, body) = response.into_parts();
    let bytes = tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        axum::body::to_bytes(body, 24 * 1024),
    )
    .await
    .map_err(|_| super::live_refusal_retry())?
    .map_err(|_| unavailable())?;
    encode_control(parts, bytes)
}

fn encode_control(parts: axum::http::response::Parts, bytes: Bytes) -> Result<Vec<u8>, ApiError> {
    let mut headers: Vec<_> = end_to_end(&parts.headers)
        .iter()
        .filter(|(name, _)| name.as_str() != OWNER_TERMINAL)
        .map(|(name, value)| {
            Ok((
                name.to_string(),
                value.to_str().map_err(|_| unavailable())?.to_owned(),
            ))
        })
        .collect::<Result<_, ApiError>>()?;
    if let Some(code) = parts
        .extensions
        .get::<crate::sharing_client::persistence::Terminal>()
    {
        // Older ingress decoders relay every header except hop-by-hop
        // fields. Nominate the marker inside the signed envelope so their
        // existing end_to_end filter also removes it.
        headers.push(("connection".to_owned(), OWNER_TERMINAL.to_owned()));
        headers.push((OWNER_TERMINAL.to_owned(), code.code().to_owned()));
    }
    if headers.len() > 64 {
        return Err(unavailable());
    }
    let reply = ControlReply {
        status: parts.status.as_u16(),
        headers,
        body_hex: hex::encode(bytes),
    };
    serde_json::to_vec(&reply)
        .ok()
        .filter(|body| body.len() <= MAX_REPLY_BYTES)
        .ok_or_else(unavailable)
}
pub(crate) async fn receive(
    State(state): State<AppState>,
    headers: HeaderMap,
    connection: Option<axum::Extension<crate::SharingConnectionCancellation>>,
    hop: budget::MemberHop,
    body: Bytes,
) -> Response {
    let mut trace = RefusalTrace::new("forward.authenticate");
    match receive_at(
        state,
        headers,
        connection.map(|value| value.0),
        hop,
        body,
        FORWARD_PATH,
        &mut trace,
    )
    .await
    {
        Ok(response) => response,
        Err(error) => trace.refuse(FORWARD_PATH, error),
    }
}
pub(crate) async fn receive_control(
    State(state): State<AppState>,
    headers: HeaderMap,
    connection: Option<axum::Extension<crate::SharingConnectionCancellation>>,
    hop: budget::MemberHop,
    body: Bytes,
) -> Response {
    let mut trace = RefusalTrace::new("forward.authenticate");
    match receive_at(
        state,
        headers,
        connection.map(|value| value.0),
        hop,
        body,
        CONTROL_PATH,
        &mut trace,
    )
    .await
    {
        Ok(response) => response,
        Err(error) => trace.refuse(CONTROL_PATH, error),
    }
}
async fn trusted_receiver_range(
    state: &AppState,
    sender: &str,
    ingress: &ForwardIngress,
    body: &[u8],
    deadline: Instant,
) -> Result<bool, ApiError> {
    member_check(deadline, async {
        #[cfg(test)]
        state.source_http_starts.member_range_pause.hold().await;
        let range = super::receiver_presentation::internal_range(body)?;
        if range
            && (sender != ingress.node_id
                || !state
                    .store
                    .source_copy_coordination_boot_capable(sender, ingress.driver.boot_id)
                    .await
                    .map_err(|_| unavailable())?)
        {
            return Err(unavailable());
        }
        Ok(range)
    })
    .await
}
async fn receive_at(
    state: AppState,
    headers: HeaderMap,
    connection: Option<crate::SharingConnectionCancellation>,
    hop: budget::MemberHop,
    body: Bytes,
    path: &'static str,
    trace: &mut RefusalTrace,
) -> Result<Response, ApiError> {
    let inherited = member_deadline(&hop, &body)?;
    let auth = authenticate(&state, &headers, path, &body, inherited).await?;
    trace.at("forward.envelope");
    let wire: ForwardRequest = serde_json::from_slice(&body).map_err(|_| invalid())?;
    trace.request_id = Some(wire.authority.request_id);
    trace.operation = Some(wire.operation);
    trace.at("forward.operation");
    let op = operation(&wire.path, wire.canonical_body.as_bytes())?;
    trace.at("forward.transport_identity");
    if !wire.valid_transport(&state.node_id, &auth.node_id, path, op) {
        return Err(unavailable());
    }
    trace.at("forward.deadline");
    let deadline = received_deadline(wire.remaining_ms, op.budget())?.min(inherited);
    let result = receive_verified(&state, &auth.node_id, connection, wire, deadline, trace).await;
    if op.media() {
        return result;
    }
    trace.at("forward.signed_reply");
    signed_answer(
        &state,
        &auth,
        path,
        deadline,
        result.map(MemberAnswer::Control),
    )
    .await
}

async fn receive_verified(
    state: &AppState,
    sender: &str,
    connection: Option<crate::SharingConnectionCancellation>,
    wire: ForwardRequest,
    deadline: Instant,
    trace: &mut RefusalTrace,
) -> Result<Response, ApiError> {
    remaining(deadline)?;
    let op = wire.operation;
    trace.at("forward.credit");
    let permit = match credit(op) {
        Ok(permit) => permit,
        Err(error) if !op.media() => return Ok(error.into_response()),
        Err(error) => return Err(error),
    };
    // The owner's retained entry and its assignment, held in this process:
    // absent after a restart, and for a request this node never assigned.
    trace.at("forward.retained_owner");
    tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        super::validate_retained_forward(
            state,
            &wire.authority,
            &wire.ingress,
            &wire.path,
            wire.canonical_body.as_bytes(),
            deadline,
        ),
    )
    .await
    .map_err(|_| super::live_refusal_retry())??;
    trace.at("forward.receiver_range");
    let receiver_range = if wire.authority.cleanup_only || op == Operation::End {
        false
    } else {
        trusted_receiver_range(
            state,
            sender,
            &wire.ingress,
            wire.canonical_body.as_bytes(),
            deadline,
        )
        .await?
    };
    if Instant::now() >= deadline {
        return Err(super::live_refusal_retry());
    }
    trace.at("forward.owner_request");
    let mut request = Request::builder()
        .method("POST")
        .uri(&wire.path)
        .body(Body::from(wire.canonical_body))
        .map_err(|_| invalid())?;
    let receiver_start_refusal_stage =
        forwarded_start_refusal(wire.receiver_start_refusal.as_deref());
    request.extensions_mut().insert(ForwardAuthentication {
        authority: wire.authority,
        ingress: wire.ingress,
        deadline,
        receiver_range,
        receiver_start_refusal_stage,
    });
    // The parent separately captures/registers this actual internal writer.
    // Its closure cannot substitute for the outer accepted driver's closure.
    trace.at("forward.connection");
    let connection = connection.ok_or_else(unavailable)?;
    request.extensions_mut().insert(connection);
    trace.at("forward.owner_deadline");
    let response = member_check(deadline, async {
        #[cfg(test)]
        state
            .source_http_starts
            .member_handler_calls
            .fetch_add(1, Ordering::Relaxed);
        Ok(super::peer_router(state.clone())
            .with_state(state.clone())
            .oneshot(request)
            .await
            .unwrap_or_else(|never| match never {}))
    })
    .await?;
    // Admission finished. Keep the actor's guarded response intact.
    drop(permit);
    Ok(response)
}
pub(crate) async fn prepare(
    State(state): State<AppState>,
    headers: HeaderMap,
    hop: budget::MemberHop,
    body: Bytes,
) -> Response {
    let mut trace = RefusalTrace::new("prepare.authenticate");
    match prepare_inner(state, headers, hop, body, &mut trace).await {
        Ok(response) => response,
        Err(error) => trace.refuse(PREPARE_PATH, error),
    }
}
async fn prepare_inner(
    state: AppState,
    headers: HeaderMap,
    hop: budget::MemberHop,
    body: Bytes,
    trace: &mut RefusalTrace,
) -> Result<Response, ApiError> {
    let inherited = member_deadline(&hop, &body)?;
    let auth = authenticate(&state, &headers, PREPARE_PATH, &body, inherited).await?;
    trace.at("prepare.envelope");
    let wire: FreshRequest = serde_json::from_slice(&body).map_err(|_| invalid())?;
    trace.request_id = Some(wire.authority.request_id);
    trace.operation = Some(wire.operation);
    trace.at("prepare.candidate_identity");
    if wire.hop != 1
        || wire.authority.candidate_node_id != state.node_id
        || !wire.authority.valid()
        || !wire.ingress.valid()
        || wire.ingress.node_id != auth.node_id
        || wire.ingress.registration_sequence.is_some()
        || operation(&wire.path, wire.canonical_body.as_bytes())? != wire.operation
        || !matches!(
            wire.operation,
            Operation::Start | Operation::Status | Operation::End
        )
    {
        return Err(unavailable());
    }
    trace.at("prepare.deadline");
    let deadline = received_deadline(wire.remaining_ms, wire.operation.budget())?.min(inherited);
    let answer = prepare_verified(&state, &auth.node_id, wire, deadline, trace).await;
    signed_answer(&state, &auth, PREPARE_PATH, deadline, answer).await
}

async fn prepare_verified(
    state: &AppState,
    sender: &str,
    wire: FreshRequest,
    deadline: Instant,
    trace: &mut RefusalTrace,
) -> Result<MemberAnswer, ApiError> {
    remaining(deadline)?;
    trace.at("prepare.credit_reply");
    let _permit = match credit(wire.operation) {
        Ok(permit) => permit,
        Err(error) => return Ok(MemberAnswer::Control(error.into_response())),
    };
    if wire.operation != Operation::Start {
        trace.at("prepare.unassigned_cleanup");
        let response = member_check(
            deadline,
            super::execute_forward_unassigned_cleanup(
                state,
                &wire.authority,
                &wire.ingress,
                &wire.path,
                wire.canonical_body.as_bytes(),
                deadline,
            ),
        )
        .await?;
        trace.at("prepare.cleanup_reply");
        return Ok(MemberAnswer::Control(response));
    }
    let fresh_headers = SourceHeaders::verified_fresh(
        wire.authority.credential_hash.clone(),
        wire.authority.principal.clone(),
        deadline,
    );
    trace.at("prepare.current_reference");
    member_check(
        deadline,
        super::current_reference(state, &fresh_headers, &wire.authority.reference),
    )
    .await?;
    trace.at("prepare.receiver_range");
    let receiver_range = trusted_receiver_range(
        state,
        sender,
        &wire.ingress,
        wire.canonical_body.as_bytes(),
        deadline,
    )
    .await?;
    trace.at("prepare.start_deadline");
    match member_check(
        deadline,
        super::prepare_forward_start(
            state,
            &wire.authority,
            wire.canonical_body.as_bytes(),
            deadline,
            receiver_range,
            forwarded_start_refusal(wire.receiver_start_refusal.as_deref()),
        ),
    )
    .await
    {
        Ok(assignment) => {
            trace.at("prepare.assignment_reply");
            Ok(MemberAnswer::Value(self::wire(&assignment)?))
        }
        Err(error) => {
            trace.at("prepare.refusal_reply");
            Ok(MemberAnswer::Control(error.into_response()))
        }
    }
}
pub(crate) async fn register_http(
    State(state): State<AppState>,
    headers: HeaderMap,
    hop: budget::MemberHop,
    body: Bytes,
) -> Response {
    let mut trace = RefusalTrace::new("custody.authenticate");
    match custody_inner(state, headers, hop, body, REGISTER_PATH, &mut trace).await {
        Ok(response) => response,
        Err(error) => trace.refuse(REGISTER_PATH, error),
    }
}
pub(crate) async fn ack_http(
    State(state): State<AppState>,
    headers: HeaderMap,
    hop: budget::MemberHop,
    body: Bytes,
) -> Response {
    let mut trace = RefusalTrace::new("custody.authenticate");
    match custody_inner(state, headers, hop, body, ACK_PATH, &mut trace).await {
        Ok(response) => response,
        Err(error) => trace.refuse(ACK_PATH, error),
    }
}
async fn custody_inner(
    state: AppState,
    headers: HeaderMap,
    hop: budget::MemberHop,
    body: Bytes,
    path: &'static str,
    trace: &mut RefusalTrace,
) -> Result<Response, ApiError> {
    let inherited = member_deadline(&hop, &body)?;
    let auth = authenticate(&state, &headers, path, &body, inherited).await?;
    trace.at("custody.envelope");
    let wire: CustodyRequest = serde_json::from_slice(&body).map_err(|_| invalid())?;
    trace.request_id = Some(wire.authority.request_id);
    trace.at("custody.wire_identity");
    if wire.hop != 1
        || !wire.authority.valid()
        || wire.authority.owner_node_id != state.node_id
        || !wire.custody.ingress.valid()
        || wire.custody.ingress.registration_sequence.is_none()
        || wire.custody.ingress.node_id != auth.node_id
        || matches!(wire.custody.action, CustodyAction::Register) != (path == REGISTER_PATH)
    {
        return Err(unavailable());
    }
    trace.at("custody.receipt_identity");
    if let CustodyAction::Ack { receipt } = &wire.custody.action {
        if !receipt.matches(&wire.custody.ingress.driver) {
            return Err(unavailable());
        }
    }
    trace.at("custody.credit");
    let _permit = credit(if matches!(wire.custody.action, CustodyAction::Register) {
        Operation::Control
    } else {
        Operation::End
    })?;
    trace.at("custody.deadline");
    let deadline = received_deadline(wire.remaining_ms, Operation::Start.budget())?.min(inherited);
    if remaining(deadline).is_err() {
        return signed_member_reply(
            &state,
            &auth,
            path,
            StatusCode::SERVICE_UNAVAILABLE,
            self::wire(&CustodyReply::Unresolved)?,
        );
    }
    trace.at("custody.ledger_write");
    let result = member_check(
        deadline,
        super::apply_forward_custody(&state, &wire.authority, &wire.custody, deadline),
    )
    .await;
    trace.at("custody.signed_reply");
    let (status, reply) = match result {
        Ok(reply) => (StatusCode::OK, reply),
        Err(error) if error.code() == Some(crate::sharing_client::SOURCE_LIVE_RETRY_CODE) => {
            (StatusCode::SERVICE_UNAVAILABLE, CustodyReply::Unresolved)
        }
        Err(error) => return Err(error),
    };
    signed_member_reply(&state, &auth, path, status, self::wire(&reply)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header;

    #[tokio::test]
    async fn channel_member_final_reserve_preserves_retry_and_authority_refusals() {
        let check_retry = |outer, bytes: Vec<u8>| {
            assert_eq!(outer, StatusCode::OK);
            let inner = decode_control(&bytes).expect("bounded answer");
            assert_eq!(inner.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(inner.headers()[header::RETRY_AFTER], "1");
            assert_eq!(
                inner
                    .extensions()
                    .get::<crate::http::error::ApiErrorCode>()
                    .expect("typed retry")
                    .code(),
                crate::sharing_client::SOURCE_LIVE_RETRY_CODE
            );
        };
        // Enough time to pack a completed answer, too little for its
        // signing reserve. A pending body may instead hit the pack timer.
        for body in [
            Body::from("completed"),
            Body::from_stream(futures_util::stream::pending::<Result<Bytes, std::io::Error>>()),
        ] {
            let (outer, bytes) = member_payload(
                CONTROL_PATH,
                Instant::now() + Duration::from_millis(40),
                Ok(MemberAnswer::Control(Response::new(body))),
            )
            .await
            .expect("retry");
            check_retry(outer, bytes);
        }
        let expired = Instant::now();
        let (outer, bytes) =
            member_payload(PREPARE_PATH, expired, Ok(MemberAnswer::Value(vec![1])))
                .await
                .expect("prepare retry");
        assert_eq!(outer, StatusCode::CONFLICT);
        assert!(!is_unassigned_retarget(&bytes));
        let inner = decode_control(&bytes).expect("prepare envelope");
        assert_eq!(inner.headers()[header::RETRY_AFTER], "1");
        let (outer, _) = member_payload(
            LOCATE_PATH,
            expired,
            Err(super::super::live_refusal_retry()),
        )
        .await
        .expect("locate retry");
        assert_eq!(outer, StatusCode::SERVICE_UNAVAILABLE);

        assert!(matches!(
            member_payload(CONTROL_PATH, expired, Err(ApiError::Unauthorized)).await,
            Err(ApiError::Unauthorized)
        ));
        let (_, bytes) = member_payload(
            CONTROL_PATH,
            Instant::now() + Duration::from_millis(40),
            Ok(MemberAnswer::Control(unavailable().into_response())),
        )
        .await
        .expect("actual refusal");
        let actual = decode_control(&bytes).expect("refusal");
        assert_eq!(actual.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(!actual.headers().contains_key(header::RETRY_AFTER));
    }

    #[test]
    fn channel_member_register_requires_two_reserves_and_verified_retry() {
        let short = custody_remaining(Instant::now() + Duration::from_millis(150))
            .expect_err("insufficient member budget");
        assert_eq!(
            short.code(),
            Some(crate::sharing_client::SOURCE_LIVE_RETRY_CODE)
        );
        assert!(custody_remaining(Instant::now() + Duration::from_secs(1)).is_ok());
        let unsigned = forwarding_failure(
            crate::http::peer_transport::PeerTransportError::UnauthenticatedStatus(503),
        );
        assert_ne!(
            unsigned.code(),
            short.code(),
            "an unsigned refusal proves nothing"
        );
    }

    #[tokio::test]
    async fn channel_member_check_expires_before_owner_dispatch() {
        let entered = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_millis(50);
        let result = member_check(deadline, std::future::pending::<Result<(), ApiError>>()).await;
        assert_eq!(
            result.expect_err("delayed check").code(),
            Some(crate::sharing_client::SOURCE_LIVE_RETRY_CODE)
        );
        assert!(member_check(deadline, async {
            entered.store(true, Ordering::Release);
            Ok(())
        })
        .await
        .is_err());
        assert!(!entered.load(Ordering::Acquire));
    }

    #[tokio::test(start_paused = true)]
    async fn shared_source_forwarding_releases_open_credit_before_long_body() {
        let pool = Arc::new(tokio::sync::Semaphore::new(1));
        let permit = pool.clone().try_acquire_owned().expect("credit");
        let stream = futures_util::stream::unfold(0, |sent| async move {
            if sent == 17 {
                return None;
            }
            tokio::time::sleep(Duration::from_secs(20)).await;
            Some((Ok::<_, std::io::Error>("a"), sent + 1))
        });
        let upstream = reqwest::Response::from(axum::http::Response::new(
            reqwest::Body::wrap_stream(stream),
        ));
        let response = stream_response(upstream, permit, Instant::now() + Duration::from_secs(25))
            .expect("head");
        assert_eq!(pool.available_permits(), 1);
        let bytes = axum::body::to_bytes(response.into_body(), 32)
            .await
            .expect("steady stream");
        assert_eq!(bytes.len(), 17);
    }

    #[test]
    fn forwarded_start_refusals_restore_only_known_metric_codes() {
        for (code, expected) in [
            (
                "copy_hevc_inspection_failed",
                Some("copy_hevc_inspection_failed"),
            ),
            ("unrecognized_refusal", None),
        ] {
            let reply = serde_json::to_vec(&ControlReply {
                status: 503,
                headers: Vec::new(),
                body_hex: hex::encode(
                    serde_json::json!({"code": code, "message": "refused"}).to_string(),
                ),
            })
            .expect("control reply");
            let response = decode_control(&reply).expect("forwarded reply");
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(
                response
                    .extensions()
                    .get::<crate::http::error::ApiErrorCode>()
                    .map(|code| code.code()),
                expected
            );
        }
    }
    /// The owner's task is started by the fresh preparation, before any
    /// forwarded envelope exists. It must still know its Start came through
    /// an ingress, or it reads the receiver's absent headers as a receiver
    /// that affirmed nothing and marks every Dolby Vision title withheld.
    #[test]
    fn fresh_preparation_headers_say_the_start_arrived_forwarded() {
        let principal =
            PlaybackPrincipal::sharing(Uuid::new_v4(), &"b".repeat(64)).expect("sharing principal");
        let fresh = SourceHeaders::verified_fresh(
            "a".repeat(64),
            principal,
            Instant::now() + Duration::from_secs(5),
        );
        assert!(fresh.forwarded_ingress().is_none());
        assert!(fresh.arrived_forwarded());
        assert!(!SourceHeaders::from(HeaderMap::new()).arrived_forwarded());
    }
    #[test]
    fn public_headers_cannot_construct_forwarded_authority() {
        let mut raw = HeaderMap::new();
        raw.insert("x-plurx-cluster-node", "owner".parse().expect("header"));
        raw.insert(
            "cinemashare-viewer",
            "a".repeat(64).parse().expect("header"),
        );
        let headers = SourceHeaders::from(raw);
        assert!(headers.authenticated_hash().is_none());
        assert!(headers.authenticated_principal().is_none());
        assert!(headers.forwarded_ingress().is_none());
        assert!(!headers.arrived_forwarded());
        assert!(!headers.cleanup_only());
    }
    #[test]
    fn forwarding_deadline_refuses_expansion_and_reserves_transit_credit() {
        assert!(received_deadline(9010, Duration::from_secs(9)).is_err());
        assert!(received_deadline(100, Duration::from_secs(9)).is_err());
        let began = Instant::now();
        let deadline = received_deadline(5000, Duration::from_secs(9)).expect("bounded remaining");
        assert!(deadline < began + Duration::from_secs(5));
    }
    #[test]
    fn forward_headers_preserve_direct_head_range_contract() {
        let mut headers = HeaderMap::new();
        for (name, value) in [
            ("content-range", "bytes 0-9/100"),
            ("accept-ranges", "bytes"),
            ("content-length", "0"),
            ("cinemashare-content-length", "10"),
            ("cinemashare-session-id", "retained"),
            ("content-type", "video/mp4"),
            ("etag", "tag"),
            ("connection", "x-hop"),
            ("x-hop", "discard"),
        ] {
            headers.insert(
                axum::http::HeaderName::from_static(name),
                value.parse().expect("header"),
            );
        }
        let forwarded = end_to_end(&headers);
        for name in [
            "content-range",
            "accept-ranges",
            "content-length",
            "cinemashare-content-length",
            "cinemashare-session-id",
            "content-type",
            "etag",
        ] {
            assert_eq!(forwarded.get(name), headers.get(name));
        }
        assert!(!forwarded.contains_key("connection"));
        assert!(!forwarded.contains_key("x-hop"));
    }
    pub(super) fn fresh() -> FreshAuthority {
        FreshAuthority {
            credential_hash: "a".repeat(64),
            principal: PlaybackPrincipal::sharing(Uuid::new_v4(), &"b".repeat(64))
                .expect("principal"),
            candidate_node_id: "worker-a".into(),
            expected_registry_boot: None,
            reference: SourcePlaybackTarget {
                server_id: Uuid::new_v4(),
                catalogue_epoch: Uuid::new_v4(),
                library_id: plurx_core::sharing::SourceId::parse("1").expect("library"),
                item_id: plurx_core::sharing::SourceId::parse("2").expect("item"),
                file_id: plurx_core::sharing::SourceId::parse("3").expect("file"),
                revision: plurx_core::sharing_catalogue_details::FileRevision::parse(
                    &"c".repeat(64),
                )
                .expect("revision"),
            },
            request_id: Uuid::new_v4(),
        }
    }
    fn ingress() -> ForwardIngress {
        ForwardIngress {
            node_id: "ingress".into(),
            driver: AcceptedDriverId {
                boot_id: Uuid::new_v4(),
                connection_id: Uuid::new_v4(),
                driver_sequence: 7,
            },
            registration_sequence: Some(11),
        }
    }
    #[test]
    fn receiver_upgrade_preserves_unknown_legacy_pin_and_range_cleanup_keeps_mode() {
        let registry = ForwardingRegistry::default();
        let mut authority = fresh();
        authority.expected_registry_boot = Some(Uuid::new_v4());
        let body = serde_json::to_vec(&serde_json::json!({"reference":authority.reference,"session":{"playback_id":"normalizer-test","request_id":authority.request_id,"copy":true,"presentation":"vod","start":0,"caps":{"v":2,"video":[{"codec":"h264","max_height":2160,"present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls","hls-bounded-range-v1"]}}})).expect("recipe");
        registry.pin(&mut authority, &body).expect("legacy pin");
        let input = super::super::parse_start_request(
            &body,
            authority.reference.item_id.as_str(),
            authority.reference.file_id.as_str(),
        )
        .expect("valid start");
        let selected = registry
            .pinned_recipe(&authority.credential_hash, &"b".repeat(64), &input)
            .expect("pin lookup")
            .expect("same public request");
        assert_eq!(selected, body);
        assert!(
            !super::super::receiver_presentation::internal_range(&selected)
                .expect("legacy remains legacy")
        );
        let mut foreign = input;
        foreign.request_id = Uuid::new_v4();
        assert!(registry
            .pinned_recipe(&authority.credential_hash, &"b".repeat(64), &foreign)
            .expect("lookup")
            .is_none());
    }
    #[test]
    fn uncertain_fresh_candidate_stays_pinned_without_assignment_authority() {
        let registry = ForwardingRegistry::default();
        let mut authority = fresh();
        let original_boot = Uuid::new_v4();
        authority.expected_registry_boot = Some(original_boot);
        registry
            .pin(
                &mut authority,
                br#"{"session":{"kind":"canonical complete recipe"}}"#,
            )
            .expect("initial pin");
        authority.candidate_node_id = "worker-b".into();
        authority.expected_registry_boot = Some(Uuid::new_v4());
        registry
            .pin(
                &mut authority,
                br#"{"session":{"kind":"canonical complete recipe"}}"#,
            )
            .expect("exact retry");
        assert_eq!(authority.candidate_node_id, "worker-a");
        assert_eq!(authority.expected_registry_boot, Some(original_boot));
        let cleanup = registry
            .pending_cleanup_route(
                &authority.credential_hash,
                &"b".repeat(64),
                authority.request_id,
                &authority.reference,
                br#"{"session":{"kind":"canonical complete recipe"}}"#,
            )
            .expect("exact original cleanup pin");
        assert_eq!((cleanup.1, cleanup.2), ("worker-a".into(), original_boot));
        assert_eq!(
            registry.pending_candidate(
                &authority.principal,
                authority.request_id,
                &authority.reference,
                br#"{"session":{"kind":"canonical complete recipe"}}"#
            ),
            Some(("worker-a".into(), Some(original_boot)))
        );
        assert!(registry
            .pending_candidate(
                &authority.principal,
                Uuid::new_v4(),
                &authority.reference,
                br#"{"session":{"kind":"canonical complete recipe"}}"#
            )
            .is_none());
        assert!(registry
            .pin(&mut authority, br#"{"session":{"kind":"changed recipe"}}"#)
            .is_err());
        let value = serde_json::to_value(&authority).expect("metadata wire");
        for forbidden in ["incarnation_id", "dispatch_generation", "owner_identity"] {
            assert!(value.get(forbidden).is_none());
        }
    }
    fn start_wire(receiver_start_refusal: Option<String>) -> ForwardRequest {
        let fresh = fresh();
        ForwardRequest {
            path: "not parsed by serde test".into(),
            canonical_body: "{}".into(),
            operation: Operation::Start,
            authority: ForwardAuthority {
                credential_hash: fresh.credential_hash,
                principal: fresh.principal,
                owner_node_id: fresh.candidate_node_id,
                incarnation_id: Uuid::new_v4(),
                dispatch_generation: 1,
                expected_registry_boot: Uuid::new_v4(),
                reference: fresh.reference,
                request_id: fresh.request_id,
                request_fingerprint: "d".repeat(64),
                playback_id: "player".into(),
                owner_identity: "e".repeat(64),
                cleanup_only: false,
            },
            ingress: ingress(),
            remaining_ms: 5000,
            hop: 1,
            receiver_start_refusal,
        }
    }
    /// Today's (pre-capability) forward wire, decoded as strictly as an older
    /// owner decodes it.
    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct OlderForwardRequest {
        path: String,
        canonical_body: String,
        operation: Operation,
        authority: ForwardAuthority,
        ingress: ForwardIngress,
        remaining_ms: u32,
        hop: u8,
    }
    /// Today's (pre-capability) PREPARE wire, decoded as an older owner does.
    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct OlderFreshRequest {
        path: String,
        canonical_body: String,
        operation: Operation,
        ingress: ForwardIngress,
        authority: FreshAuthority,
        remaining_ms: u32,
        hop: u8,
    }
    /// The same rule on the PREPARE wire, which carries a refusal the owner
    /// answers before any assignment.
    #[test]
    fn the_refusal_stage_affirmation_crosses_prepare_only_between_capable_nodes() {
        let prepare = |receiver_start_refusal| FreshRequest {
            path: "not parsed by serde test".into(),
            canonical_body: "{}".into(),
            operation: Operation::Start,
            authority: fresh(),
            ingress: ingress(),
            remaining_ms: 5000,
            hop: 1,
            receiver_start_refusal,
        };
        // New ingress, older owner: nothing sent, the older decoder accepts it.
        let bytes = serde_json::to_vec(&prepare(forward_start_refusal(true, false))).expect("wire");
        serde_json::from_slice::<OlderFreshRequest>(&bytes).expect("an older owner decodes it");
        let forced = serde_json::to_vec(&prepare(forward_start_refusal(true, true))).expect("wire");
        assert!(serde_json::from_slice::<OlderFreshRequest>(&forced).is_err());
        // Older ingress, new owner: read as no affirmation.
        let older = serde_json::from_slice::<FreshRequest>(&bytes).expect("new owner decodes");
        assert!(!forwarded_start_refusal(
            older.receiver_start_refusal.as_deref()
        ));
        // Both new.
        let both = serde_json::from_slice::<FreshRequest>(&forced).expect("new owner decodes");
        assert!(forwarded_start_refusal(
            both.receiver_start_refusal.as_deref()
        ));
    }
    /// AC-7 across the forward, in a mixed cluster. A new ingress sends the
    /// `stage-v1` affirmation only to an owner that advertises it; an older
    /// owner, which would refuse the field, never sees it; a new owner reads
    /// an older ingress's wire as "no affirmation".
    #[test]
    fn the_refusal_stage_affirmation_crosses_the_forward_only_between_capable_nodes() {
        use super::super::receiver_presentation::START_REFUSAL_RECEIVER_HEADER_VALUE as STAGE_V1;
        // New ingress, older owner: the owner's heartbeat lacks the
        // capability, so no field is sent, and the older decoder accepts the
        // wire. Had the field been sent, that decoder would refuse it.
        let to_older = start_wire(forward_start_refusal(true, false));
        let bytes = serde_json::to_vec(&to_older).expect("wire");
        assert!(!String::from_utf8_lossy(&bytes).contains("receiver_start_refusal"));
        serde_json::from_slice::<OlderForwardRequest>(&bytes).expect("an older owner decodes it");
        let forced = serde_json::to_vec(&start_wire(Some(STAGE_V1.into()))).expect("wire");
        assert!(
            serde_json::from_slice::<OlderForwardRequest>(&forced).is_err(),
            "the field must never reach an older owner"
        );
        // A receiver that did not affirm gets nothing, even from a capable owner.
        assert_eq!(forward_start_refusal(false, true), None);

        // Older ingress, new owner: no field, read as no affirmation.
        let older = serde_json::from_slice::<ForwardRequest>(&bytes).expect("new owner decodes");
        assert_eq!(older.receiver_start_refusal, None);
        assert!(!forwarded_start_refusal(
            older.receiver_start_refusal.as_deref()
        ));

        // Both new: the affirmation crosses and the owner trusts only its
        // exact value.
        let both = start_wire(forward_start_refusal(true, true));
        let bytes = serde_json::to_vec(&both).expect("wire");
        let received = serde_json::from_slice::<ForwardRequest>(&bytes).expect("decoded");
        assert!(forwarded_start_refusal(
            received.receiver_start_refusal.as_deref()
        ));
        assert!(!forwarded_start_refusal(Some("stage-v2")));

        // The owner's Start handler reads the forwarded value, not the
        // (absent) receiver headers its rebuilt request carries.
        let wire = start_wire(None);
        let forwarded = |stage| SourceHeaders {
            headers: HeaderMap::new(),
            budget: None,
            forwarded: Some(ForwardAuthentication {
                authority: wire.authority.clone(),
                ingress: wire.ingress.clone(),
                deadline: Instant::now() + Duration::from_secs(5),
                receiver_range: false,
                receiver_start_refusal_stage: stage,
            }),
            fresh: None,
            receiver_range: None,
        };
        assert!(forwarded(true).receiver_start_refusal_stage());
        assert!(!forwarded(false).receiver_start_refusal_stage());
        let mut direct = HeaderMap::new();
        direct.insert(
            super::super::receiver_presentation::START_REFUSAL_RECEIVER_HEADER,
            STAGE_V1.parse().expect("header"),
        );
        assert!(SourceHeaders::from(direct).receiver_start_refusal_stage());
    }
    #[test]
    fn retained_forward_refuses_second_hop_and_end_new_custody() {
        let fresh = fresh();
        let authority = ForwardAuthority {
            credential_hash: fresh.credential_hash,
            principal: fresh.principal,
            owner_node_id: fresh.candidate_node_id,
            incarnation_id: Uuid::new_v4(),
            dispatch_generation: 1,
            expected_registry_boot: Uuid::new_v4(),
            reference: fresh.reference,
            request_id: fresh.request_id,
            request_fingerprint: "d".repeat(64),
            playback_id: "player".into(),
            owner_identity: "e".repeat(64),
            cleanup_only: false,
        };
        let mut request = ForwardRequest {
            path: "not parsed by transport test".into(),
            canonical_body: "{}".into(),
            operation: Operation::Resources,
            authority,
            ingress: ingress(),
            remaining_ms: 5000,
            hop: 1,
            receiver_start_refusal: None,
        };
        assert!(request.valid_transport("worker-a", "ingress", FORWARD_PATH, Operation::Resources));
        request.hop = 2;
        assert!(!request.valid_transport(
            "worker-a",
            "ingress",
            FORWARD_PATH,
            Operation::Resources
        ));
        request.hop = 1;
        request.operation = Operation::End;
        assert!(!request.valid_transport("worker-a", "ingress", CONTROL_PATH, Operation::End));
        request.ingress.registration_sequence = None;
        assert!(request.valid_transport("worker-a", "ingress", CONTROL_PATH, Operation::End));
        request.operation = Operation::Status;
        assert!(!request.valid_transport("worker-a", "ingress", CONTROL_PATH, Operation::Status));
        request.authority.cleanup_only = true;
        assert!(request.valid_transport("worker-a", "ingress", CONTROL_PATH, Operation::Status));
        request.operation = Operation::Control;
        request.ingress.registration_sequence = Some(11);
        assert!(!request.valid_transport("worker-a", "ingress", CONTROL_PATH, Operation::Control));
    }
    #[test]
    fn fresh_cleanup_refuses_locality_fallback_but_exact_pending_owner_routes() {
        let authority = fresh();
        let fresh_route = ForwardRoute::Fresh(Box::new(authority.clone()));
        assert!(remote_operation_allowed(&fresh_route, Operation::Start));
        assert!(!remote_operation_allowed(&fresh_route, Operation::End));
        assert!(!remote_operation_allowed(&fresh_route, Operation::Status));
        let missing_boot = ForwardRoute::Pending(Box::new(authority.clone()));
        assert!(!remote_operation_allowed(&missing_boot, Operation::End));
        let mut authority = authority;
        authority.expected_registry_boot = Some(Uuid::new_v4());
        let pending = ForwardRoute::Pending(Box::new(authority));
        assert!(remote_operation_allowed(&pending, Operation::End));
        assert!(remote_operation_allowed(&pending, Operation::Status));
        assert!(!remote_operation_allowed(&pending, Operation::Resources));
    }
    #[test]
    fn shared_review_old_ingress_keeps_signed_status_marker_private() {
        use crate::sharing_client::persistence::Terminal;
        for terminal in [Terminal::Ended, Terminal::Superseded] {
            let (mut parts, _) = Response::new(Body::empty()).into_parts();
            parts.extensions.insert(terminal);
            parts.headers.insert("x-ordinary", "kept".parse().unwrap());
            let wire = encode_control(
                parts,
                Bytes::from_static(br#"{"state":"unresolved","incarnation_id":"fixture"}"#),
            )
            .unwrap();
            // The base decoder appends every signed header, then only
            // applies the ordinary hop-by-hop filter.
            let reply: ControlReply = serde_json::from_slice(&wire).unwrap();
            let mut headers = HeaderMap::new();
            for (key, value) in reply.headers {
                headers.append(
                    axum::http::HeaderName::try_from(key).unwrap(),
                    value.parse().unwrap(),
                );
            }
            let legacy = end_to_end(&headers);
            assert_eq!(legacy["x-ordinary"], "kept");
            assert!(!legacy.contains_key(OWNER_TERMINAL));
            assert!(!legacy.contains_key("connection"));
            let current = decode_control(&wire).unwrap();
            assert_eq!(current.extensions().get::<Terminal>(), Some(&terminal));
            assert_eq!(current.headers(), &legacy);
        }
    }

    #[tokio::test]
    async fn signed_control_projection_preserves_complete_body_and_headers() {
        let original = Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header("content-length", "3")
            .header("content-range", "bytes 0-2/3")
            .header("cinemashare-control-epoch", "17")
            .body(Body::from(vec![0u8, 128, 255]))
            .expect("bounded response");
        let wire = pack_control(original, Instant::now() + Duration::from_secs(1))
            .await
            .expect("projection");
        let response = decode_control(&wire).expect("signed projection decode");
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.headers()["content-range"], "bytes 0-2/3");
        assert_eq!(response.headers()["cinemashare-control-epoch"], "17");
        let body = axum::body::to_bytes(response.into_body(), 3)
            .await
            .expect("unchanged bytes");
        assert_eq!(body.as_ref(), &[0u8, 128, 255]);
    }
    #[test]
    fn held_media_and_fresh_control_cannot_starve_end_or_ack_capacity() {
        let media = Arc::new(tokio::sync::Semaphore::new(1));
        let control = Arc::new(tokio::sync::Semaphore::new(1));
        let cleanup = Arc::new(tokio::sync::Semaphore::new(2));
        let _body = credit_from(Operation::Direct, &media, &control, &cleanup).expect("held body");
        let _fresh =
            credit_from(Operation::Start, &media, &control, &cleanup).expect("fresh prepare");
        assert!(credit_from(Operation::Resources, &media, &control, &cleanup).is_err());
        assert!(credit_from(Operation::Control, &media, &control, &cleanup).is_err());
        let _end = credit_from(Operation::End, &media, &control, &cleanup).expect("End cleanup");
        let _ack = credit_from(Operation::End, &media, &control, &cleanup).expect("Ack cleanup");
        assert!(credit_from(Operation::End, &media, &control, &cleanup).is_err());
    }
    #[test]
    fn locate_asks_only_reachable_addressable_other_peers() {
        let peer = |id: &str, raft_id| ActivityPeer {
            node_id: id.to_owned(),
            raft_id,
            http_base: Some(format!("http://{id}")),
            reachable: true,
        };
        let targets = locate_targets(
            vec![
                ActivityPeer {
                    reachable: false,
                    ..peer("lab3", 7)
                },
                peer("lab6", 6),
                peer("self", 1),
                ActivityPeer {
                    http_base: None,
                    ..peer("lab4", 4)
                },
            ],
            "self",
        );
        assert_eq!(
            targets
                .iter()
                .map(|p| p.node_id.as_str())
                .collect::<Vec<_>>(),
            ["lab6"]
        );
    }
    #[tokio::test]
    async fn full_credit_pool_answers_429_with_retry_after() {
        let media = Arc::new(tokio::sync::Semaphore::new(1));
        let control = Arc::new(tokio::sync::Semaphore::new(1));
        let cleanup = Arc::new(tokio::sync::Semaphore::new(1));
        let _held = credit_from(Operation::Direct, &media, &control, &cleanup).expect("held");
        let response = credit_from(Operation::Direct, &media, &control, &cleanup)
            .expect_err("pool is full")
            .into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "1");
    }
    #[tokio::test]
    async fn bounded_control_response_refuses_oversize_and_expired_deadline() {
        let response = Response::new(Body::from(vec![0u8; 24 * 1024 + 1]));
        assert!(
            pack_control(response, Instant::now() + Duration::from_secs(1))
                .await
                .is_err()
        );
        assert!(remaining(Instant::now()).is_err());
        assert!(received_deadline(u32::MAX, Duration::from_secs(305)).is_err());
        let headers = SourceHeaders::from(HeaderMap::new());
        assert!(headers.deadline(Duration::from_secs(1)) < Instant::now() + Duration::from_secs(2));
    }
    #[test]
    fn only_exact_unassigned_retarget_releases_a_fresh_candidate_pin() {
        let registry = ForwardingRegistry::default();
        let mut authority = fresh();
        authority.expected_registry_boot = Some(Uuid::new_v4());
        registry
            .pin(
                &mut authority,
                br#"{"session":{"kind":"canonical-recipe"}}"#,
            )
            .expect("pin");
        let mut other = authority.clone();
        other.candidate_node_id = "other-worker".into();
        assert!(!registry
            .unpin_unassigned_retarget(&other, br#"{"session":{"kind":"canonical-recipe"}}"#));
        assert!(!registry
            .unpin_unassigned_retarget(&authority, br#"{"session":{"kind":"different-recipe"}}"#));
        assert!(registry
            .pending_candidate(
                &authority.principal,
                authority.request_id,
                &authority.reference,
                br#"{"session":{"kind":"canonical-recipe"}}"#
            )
            .is_some());
        assert!(registry
            .unpin_unassigned_retarget(&authority, br#"{"session":{"kind":"canonical-recipe"}}"#));
        assert!(registry
            .pending_candidate(
                &authority.principal,
                authority.request_id,
                &authority.reference,
                br#"{"session":{"kind":"canonical-recipe"}}"#
            )
            .is_none());
    }
    #[test]
    fn generic_conflict_unknown_reply_and_pending_never_authorize_relocate() {
        let reply = |status, code| {
            serde_json::to_vec(&ControlReply {
                status,
                headers: vec![],
                body_hex: hex::encode(serde_json::json!({"code":code}).to_string()),
            })
            .expect("control")
        };
        assert!(!is_unassigned_retarget(&reply(
            409,
            "sharing_start_conflict"
        )));
        assert!(!is_unassigned_retarget(&reply(
            503,
            "sharing_start_unresolved"
        )));
        assert!(!is_unassigned_retarget(&reply(
            503,
            "sharing_start_relocate_unassigned"
        )));
        assert!(!is_unassigned_retarget(b"lost or malformed reply"));
        assert!(is_unassigned_retarget(&reply(
            409,
            "sharing_start_relocate_unassigned"
        )));
    }

    #[test]
    fn internal_envelope_refuses_unknown_fields() {
        let request = FreshRequest {
            path: "not parsed by serde test".into(),
            canonical_body: "{}".into(),
            operation: Operation::Start,
            authority: fresh(),
            ingress: ingress(),
            remaining_ms: 5000,
            hop: 1,
            receiver_start_refusal: None,
        };
        let mut value = serde_json::to_value(request).expect("valid envelope");
        assert!(serde_json::from_value::<FreshRequest>(value.clone()).is_ok());
        value
            .as_object_mut()
            .expect("object")
            .insert("extra".into(), serde_json::json!("public header"));
        assert!(serde_json::from_value::<FreshRequest>(value).is_err());
        assert!(!valid_hash(&"A".repeat(64)));
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocateEnvelope {
    hop: u8,
    remaining_ms: u32,
    authority: FreshAuthority,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocationReply {
    node_id: String,
    registry_boot_id: Uuid,
    reference: SourcePlaybackTarget,
    available: bool,
    size: Option<i64>,
    mtime: Option<i64>,
    /// Available replies carry a filesystem only to an ingress that asked for
    /// it. A legacy reply is still eligible and ranks as network storage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    filesystem: Option<super::SourceFilesystem>,
}
impl LocationReply {
    fn for_request(mut self, filesystem_requested: bool) -> Self {
        if !filesystem_requested {
            self.filesystem = None;
        }
        self
    }

    fn exact(&self, node: &str, reference: &SourcePlaybackTarget) -> bool {
        self.node_id == node
            && &self.reference == reference
            && self.registry_boot_id.get_version_num() == 4
            && self.registry_boot_id.get_variant() == uuid::Variant::RFC4122
            && match (self.available, self.size, self.mtime, self.filesystem) {
                (true, Some(size), Some(mtime), _) => size >= 0 && mtime >= 0,
                (false, None, None, None) => true,
                _ => false,
            }
    }
}

// This opt-in changes only the shape of the signed observation. The exact
// request still has to authorize the same file and member with or without it.
fn locate_filesystem_requested(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(SOURCE_LOCATE_FILESYSTEM_HEADER).iter();
    values
        .next()
        .is_some_and(|value| value.as_bytes() == SOURCE_LOCATE_FILESYSTEM_V1.as_bytes())
        && values.next().is_none()
}

/// Peers worth asking to locate after the membership directory applies the
/// route policy: reachable, addressable, and distinct from this node.
fn locate_targets(peers: Vec<ActivityPeer>, own_node_id: &str) -> Vec<ActivityPeer> {
    peers
        .into_iter()
        .filter(|peer| peer.node_id != own_node_id && peer.reachable && peer.http_base.is_some())
        .collect()
}

/// Cold routing hints only. A timeout may try another read-only peer before
/// any claim exists; once FreshPrepare is sent, its original candidate remains
/// pinned and this collector must never be used to reconstruct its owner.
pub(super) async fn collect_fresh_location(
    state: &AppState,
    principal: &PlaybackPrincipal,
    credential_hash: &str,
    reference: &SourcePlaybackTarget,
    request_id: Uuid,
    deadline: Instant,
) -> Result<Option<super::OwnerCandidate>, ApiError> {
    let deadline = deadline.min(Instant::now() + Duration::from_secs(9));
    let peers = tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        state
            .cluster
            .media_targets_for_route(crate::http::learner_route_eligible(
                &axum::http::Method::POST,
                LOCATE_PATH,
            )),
    )
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())?;
    let mut peers = locate_targets(peers, &state.node_id);
    peers.sort_by(|a, b| a.node_id.cmp(&b.node_id));
    peers.dedup_by(|a, b| a.node_id == b.node_id);
    if peers.len() > 64 {
        return Err(unavailable());
    }
    // Every current peer starts before we await any one of them. A blackhole
    // cannot conceal a later eligible node. The awaited stream owns all finite
    // network futures; dropping it cancels them without a detached task.
    #[cfg(test)]
    eprintln!("Source locate current eligible peers={}", peers.len());
    let mut probes = futures_util::stream::FuturesUnordered::new();
    for peer in peers {
        if !state
            .store
            .source_copy_coordination_capable(&peer.node_id)
            .await
            .map_err(|_| unavailable())?
        {
            continue;
        }
        let wire = LocateEnvelope {
            hop: 1,
            remaining_ms: remaining(deadline)?,
            authority: FreshAuthority {
                credential_hash: credential_hash.to_owned(),
                principal: principal.clone(),
                candidate_node_id: peer.node_id.clone(),
                expected_registry_boot: None,
                reference: reference.clone(),
                request_id,
            },
        };
        probes.push(async move {
            let response = bounded(state, &peer.node_id, LOCATE_PATH, &wire, deadline)
                .await
                .ok()?;
            #[cfg(test)]
            eprintln!(
                "Source locate RPC reply status={} bytes={}",
                response.status,
                response.body.len()
            );
            if response.status != StatusCode::OK || response.body.len() > 8192 {
                return None;
            }
            let reply = serde_json::from_slice::<LocationReply>(&response.body).ok()?;
            #[cfg(test)]
            eprintln!(
                "Source locate reply exact={} available={}",
                reply.exact(&peer.node_id, reference),
                reply.available
            );
            (reply.exact(&peer.node_id, reference) && reply.available).then(|| {
                super::OwnerCandidate {
                    node_id: reply.node_id,
                    registry_boot_id: reply.registry_boot_id,
                    filesystem: reply.filesystem.unwrap_or(super::SourceFilesystem::Network),
                }
            })
        });
    }
    let mut available = Vec::new();
    while let Some(result) = probes.next().await {
        if let Some(location) = result {
            available.push(location);
        }
    }
    // The same ranking the ingress applies to this result and its own node.
    Ok(super::preferred_owner(available))
}

pub(crate) async fn locate(
    State(state): State<AppState>,
    connection: Option<axum::Extension<crate::SharingConnectionCancellation>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    match locate_received(
        &state,
        connection.as_ref().map(|connection| &connection.0),
        &headers,
        &body,
    )
    .await
    {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}
async fn locate_received(
    state: &AppState,
    connection: Option<&crate::SharingConnectionCancellation>,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Response, ApiError> {
    let began = Instant::now();
    if body.is_empty() || body.len() > 16 * 1024 {
        return Err(invalid());
    }
    let wire: LocateEnvelope = serde_json::from_slice(body).map_err(|_| invalid())?;
    if wire.hop != 1 || !wire.authority.valid() || wire.authority.candidate_node_id != state.node_id
    {
        return Err(invalid());
    }
    let deadline = received_deadline(wire.remaining_ms, Duration::from_secs(9))?
        .min(began + Duration::from_millis(u64::from(wire.remaining_ms - 100)));
    let auth = authenticate(state, headers, LOCATE_PATH, body, deadline).await?;
    let filesystem_requested = locate_filesystem_requested(headers);
    let permit = credit(Operation::Start)?;
    let observation = member_check(
        deadline,
        super::source_forward_locality(
            state,
            &wire.authority,
            connection.ok_or_else(unavailable)?,
            deadline,
            filesystem_requested,
        ),
    )
    .await;
    let observation = match observation {
        Ok(observation) => observation,
        Err(error) => return signed_answer(state, &auth, LOCATE_PATH, deadline, Err(error)).await,
    };
    let (available, size, mtime, filesystem) = match observation {
        Some(super::LocatedSource {
            size,
            mtime,
            filesystem,
        }) if size >= 0 && mtime >= 0 => (true, Some(size), Some(mtime), Some(filesystem)),
        Some(_) => return Err(unavailable()),
        None => (false, None, None, None),
    };
    let reply = LocationReply {
        node_id: state.node_id.clone(),
        registry_boot_id: state.sharing.accepted_drivers.boot_id(),
        reference: wire.authority.reference,
        available,
        size,
        mtime,
        filesystem,
    }
    .for_request(filesystem_requested);
    let body = serde_json::to_vec(&reply).map_err(|_| unavailable())?;
    if body.len() > 8192 {
        return Err(unavailable());
    }
    let response = signed_answer(
        state,
        &auth,
        LOCATE_PATH,
        deadline,
        Ok(MemberAnswer::Value(body)),
    )
    .await;
    drop(permit);
    response
}

#[cfg(test)]
mod locality_tests {
    use super::*;
    use axum::http::HeaderValue;
    #[tokio::test(start_paused = true)]
    async fn a_slow_start_refusal_probe_preserves_the_forwarding_budget() {
        let start = tokio::time::Instant::now();
        let tight = start + Duration::from_millis(141);
        let probe = start_refusal_probe_deadline(tight).expect("advisory budget");
        assert_eq!(probe, start + Duration::from_millis(20));
        assert!(tokio::time::timeout_at(probe, std::future::pending::<()>())
            .await
            .is_err());
        assert!(tight.duration_since(tokio::time::Instant::now()) >= Duration::from_millis(120));
        let now = tokio::time::Instant::now();
        assert!(start_refusal_probe_deadline(now + Duration::from_millis(101)).is_none());
        assert_eq!(
            start_refusal_probe_deadline(now + Duration::from_secs(5)),
            Some(now + Duration::from_millis(50))
        );
    }

    #[test]
    fn locate_replies_preserve_the_legacy_wire_without_an_exact_filesystem_opt_in() {
        #[derive(Deserialize, PartialEq)]
        #[serde(deny_unknown_fields)]
        struct Legacy {
            node_id: String,
            registry_boot_id: Uuid,
            reference: SourcePlaybackTarget,
            available: bool,
            size: Option<i64>,
            mtime: Option<i64>,
        }

        let authority = super::tests::fresh();
        let legacy = Legacy {
            node_id: authority.candidate_node_id,
            registry_boot_id: Uuid::new_v4(),
            reference: authority.reference,
            available: true,
            size: Some(123),
            mtime: Some(456),
        };
        let reply = |headers: &HeaderMap| {
            serde_json::to_vec(
                &LocationReply {
                    node_id: legacy.node_id.clone(),
                    registry_boot_id: legacy.registry_boot_id,
                    reference: legacy.reference.clone(),
                    available: legacy.available,
                    size: legacy.size,
                    mtime: legacy.mtime,
                    filesystem: Some(super::super::SourceFilesystem::Local),
                }
                .for_request(locate_filesystem_requested(headers)),
            )
            .expect("locate reply serializes")
        };
        let check_legacy = |headers: &HeaderMap| {
            let wire = reply(headers);
            let decoded = serde_json::from_slice::<Legacy>(&wire).expect("legacy wire");
            assert!(decoded == legacy);
            let upgraded = serde_json::from_slice::<LocationReply>(&wire)
                .expect("new ingress reads legacy reply");
            assert!(upgraded.exact(&legacy.node_id, &legacy.reference));
            assert_eq!(upgraded.filesystem, None);
        };

        let mut headers = HeaderMap::new();
        check_legacy(&headers);
        headers.insert(
            SOURCE_LOCATE_FILESYSTEM_HEADER,
            HeaderValue::from_static("unknown"),
        );
        check_legacy(&headers);
        let version = HeaderValue::from_static(SOURCE_LOCATE_FILESYSTEM_V1);
        headers.insert(SOURCE_LOCATE_FILESYSTEM_HEADER, version.clone());
        let negotiated = reply(&headers);
        assert!(serde_json::from_slice::<Legacy>(&negotiated).is_err());
        let negotiated = serde_json::from_slice::<LocationReply>(&negotiated)
            .expect("new ingress reads opted-in reply");
        assert!(negotiated.exact(&legacy.node_id, &legacy.reference));
        assert_eq!(
            negotiated.filesystem,
            Some(super::super::SourceFilesystem::Local)
        );
        headers.append(SOURCE_LOCATE_FILESYSTEM_HEADER, version);
        check_legacy(&headers);
    }

    #[test]
    fn source_location_reply_requires_signed_target_full_reference_and_complete_file_evidence() {
        let authority = super::tests::fresh();
        let mut reply = LocationReply {
            node_id: authority.candidate_node_id.clone(),
            registry_boot_id: Uuid::new_v4(),
            reference: authority.reference.clone(),
            available: true,
            size: Some(100),
            mtime: Some(1000),
            filesystem: Some(super::super::SourceFilesystem::Local),
        };
        assert!(reply.exact(&authority.candidate_node_id, &authority.reference));
        // An older peer sends no class; the collector ranks it as network.
        reply.filesystem = None;
        assert!(reply.exact(&authority.candidate_node_id, &authority.reference));
        // An absent file has no filesystem to report.
        let absent = LocationReply {
            available: false,
            size: None,
            mtime: None,
            filesystem: Some(super::super::SourceFilesystem::Local),
            node_id: reply.node_id.clone(),
            registry_boot_id: reply.registry_boot_id,
            reference: reply.reference.clone(),
        };
        assert!(!absent.exact(&authority.candidate_node_id, &authority.reference));
        reply.size = None;
        assert!(!reply.exact(&authority.candidate_node_id, &authority.reference));
        reply.size = Some(-1);
        assert!(!reply.exact(&authority.candidate_node_id, &authority.reference));
        reply.size = Some(100);
        let different = super::tests::fresh().reference;
        let mut wrong_reference = different.clone();
        wrong_reference.item_id =
            plurx_core::sharing::SourceId::parse("999").expect("bounded test item");
        assert!(!reply.exact(&authority.candidate_node_id, &wrong_reference));
        reply.node_id = "different-peer".into();
        assert!(!reply.exact(&authority.candidate_node_id, &authority.reference));
    }
    #[test]
    fn authenticated_exact_settled_end_reclaims_only_its_bounded_routing_pin() {
        use super::tests::fresh;
        let registry = ForwardingRegistry::default();
        let mut first = fresh();
        first.expected_registry_boot = Some(Uuid::new_v4());
        registry
            .pin(&mut first, br#"{"session":{"kind":"recipe"}}"#)
            .expect("first pin");
        for _ in 1..HELD_MAX {
            let mut next = fresh();
            next.expected_registry_boot = Some(Uuid::new_v4());
            registry
                .pin(&mut next, br#"{"session":{"kind":"recipe"}}"#)
                .expect("bounded pending pin");
        }
        let mut overflow = fresh();
        assert!(registry
            .pin(&mut overflow, br#"{"session":{"kind":"recipe"}}"#)
            .is_err());
        let mut receipt = serde_json::json!({"reference": first.reference,
            "request_id": first.request_id,"incarnation_id":Uuid::new_v4(),
            "confirmation_id":Uuid::new_v4(),"state":"settled","settled":true});
        let control = |value: &serde_json::Value| {
            serde_json::to_vec(&ControlReply {
                status: 200,
                headers: Vec::new(),
                body_hex: hex::encode(serde_json::to_vec(value).expect("receipt JSON")),
            })
            .expect("signed control payload fixture")
        };
        assert!(settled_cleanup_reply(&first, &control(&receipt)));
        receipt["request_id"] = serde_json::json!(Uuid::new_v4());
        assert!(!settled_cleanup_reply(&first, &control(&receipt)));
        assert_eq!(
            registry.fresh.lock().expect("pins").len(),
            HELD_MAX,
            "mismatch/unknown cannot reclaim routing authority"
        );
        receipt["request_id"] = serde_json::json!(first.request_id);
        if settled_cleanup_reply(&first, &control(&receipt)) {
            registry.unpin_assigned(&first);
        }
        registry
            .pin(&mut overflow, br#"{"session":{"kind":"recipe"}}"#)
            .expect("settled exact cache slot reclaimed");
        assert_eq!(registry.fresh.lock().expect("pins").len(), HELD_MAX);
    }
}
