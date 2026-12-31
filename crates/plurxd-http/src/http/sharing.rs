//! Closed sharing management and peer surfaces. Never mount peers on the local API.
use super::{error::ApiError, extract::AdminUser};
use crate::state::{clock_ms, AppState};
use axum::{
    body::{to_bytes, Body},
    extract::{Path, RawQuery, State},
    http::{header, HeaderMap, Request, StatusCode, Uri},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Json, Router,
};
use plurx_core::{error::StoreError, secrets::Secret, sharing::*, store::keys};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use std::{sync::LazyLock, time::Duration};
use uuid::Uuid;

/// Room for the longest invitation or address list.
const BODY_LIMIT: usize = 128 * 1024;
/// What another Cinema may send: a claim or a rotation, and never a list.
const PEER_BODY_LIMIT: usize = 16 * 1024;
/// Admin reads the sharing page needs from every node, whatever its role: the
/// Tailscale account (from its key's holder), each node's own setup, and this
/// node's own transport state, which is read from memory.
pub(crate) const SERVER_VIEWS: &[&str] = &[
    "/api/v1/sharing/status",
    "/api/v1/sharing/network-authorization",
    "/api/v1/sharing/nodes",
];
pub(crate) async fn local_peer_refusal() -> ApiError {
    failure(StatusCode::NOT_FOUND, "sharing_not_found")
}
static PEER_REQUESTS: LazyLock<tokio::sync::Semaphore> =
    LazyLock::new(|| tokio::sync::Semaphore::new(32));
fn failure(status: StatusCode, code: &'static str) -> ApiError {
    ApiError::typed(status, code, code.replace('_', " "))
}
fn invalid() -> ApiError {
    failure(StatusCode::BAD_REQUEST, "sharing_invalid_request")
}
/// A store that cannot answer is an outage of this Source, not a refusal:
/// the typed 503 carries `Retry-After`, which a receiver reads as
/// "unavailable for now" and never as a revocation. The answer does not say
/// what failed, so the log does.
fn authority(error: StoreError) -> ApiError {
    tracing::warn!(%error, "sharing authority unavailable");
    ApiError::TypedRetry {
        status: StatusCode::SERVICE_UNAVAILABLE,
        code: "sharing_authority_unavailable",
        message: "sharing authority unavailable".into(),
        retry_after_seconds: 1,
    }
}
async fn body<T: DeserializeOwned>(body: Body) -> Result<T, ApiError> {
    bounded_body(body, BODY_LIMIT).await
}
async fn bounded_body<T: DeserializeOwned>(body: Body, limit: usize) -> Result<T, ApiError> {
    let bytes = to_bytes(body, limit).await.map_err(|_| invalid())?;
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}
fn id(value: &str) -> Result<Uuid, ApiError> {
    let id = Uuid::parse_str(value).map_err(|_| invalid())?;
    if id.to_string() != value {
        return Err(invalid());
    }
    Ok(id)
}
fn query_id(query: Option<&str>, field: &str) -> Result<Option<Uuid>, ApiError> {
    let Some(query) = query.filter(|query| !query.is_empty()) else {
        return Ok(None);
    };
    if query.len() > 128 {
        return Err(invalid());
    }
    let (key, value) = query.split_once('=').ok_or_else(invalid)?;
    if key != field {
        return Err(invalid());
    }
    id(value).map(Some)
}
pub(super) fn credential(headers: &HeaderMap) -> Result<Secret, ApiError> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let value = values
        .next()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("CinemaShare "))
        .ok_or_else(|| failure(StatusCode::UNAUTHORIZED, "sharing_peer_auth_failed"))?;
    if values.next().is_some() {
        return Err(failure(
            StatusCode::UNAUTHORIZED,
            "sharing_peer_auth_failed",
        ));
    }
    let secret = Secret::from_cleartext(value);
    validate_secret(&secret)
        .map_err(|_| failure(StatusCode::UNAUTHORIZED, "sharing_peer_auth_failed"))?;
    Ok(secret)
}
fn mutation(result: MutationOutcome) -> Result<Json<Value>, ApiError> {
    match result {
        MutationOutcome::Capacity => {
            Err(failure(StatusCode::TOO_MANY_REQUESTS, "sharing_capacity"))
        }
        MutationOutcome::Applied => Ok(Json(json!({"updated":true}))),
        MutationOutcome::Conflict => {
            Err(failure(StatusCode::CONFLICT, "sharing_generation_conflict"))
        }
        MutationOutcome::NotFound => Err(failure(StatusCode::NOT_FOUND, "sharing_not_found")),
        MutationOutcome::Expired => Err(failure(StatusCode::GONE, "sharing_expired")),
    }
}
pub(crate) fn admin_router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/sharing/settings", get(settings).put(save_settings))
        .route("/sharing/status", get(status))
        .route(
            "/sharing/network-authorization",
            get(network_authorization_status).put(network_authorization),
        )
        .route(
            "/sharing/network-authorization/stranded/{invitation}",
            delete(discard_stranded),
        )
        .route("/sharing/nodes", get(nodes))
        .route("/sharing/own-node", delete(remove_own_node))
        .route("/sharing/route", put(choose_route))
        .route("/sharing/route/retire", post(retire_route))
        .route("/sharing/connection", post(connection))
        .route("/sharing/endpoints", get(manifest).put(save_manifest))
        .route("/sharing/invitations", get(open_invitations).post(invite))
        .route("/sharing/invitations/{id}", delete(cancel_invite))
        .route("/sharing/exports", get(exports))
        .route("/sharing/exports/{id}/approve", post(approve))
        .route("/sharing/exports/{id}/libraries", put(scope))
        .route("/sharing/exports/{id}/name", put(export_name))
        .route("/sharing/exports/{id}/device-links", post(device_links))
        .route("/sharing/exports/{id}", delete(revoke))
        .route("/sharing/imports", get(imports).post(create_import))
        .route("/sharing/imports/{id}/re-pair", post(re_pair))
        .route("/sharing/imports/{id}/rotate", post(rotate_import))
        .route(
            "/sharing/imports/{id}/assignments",
            get(assignment_snapshot).put(assignments),
        )
        .route("/sharing/imports/{id}/endpoints", put(import_endpoints))
        .route("/sharing/imports/{id}/name", put(import_name))
        .route("/sharing/imports/{id}/connection", get(import_connection))
        .route("/sharing/imports/{id}", delete(disconnect))
        .route("/sharing/plex/servers", get(plex_servers))
        .route("/sharing/imports/plex", post(plex_import))
        .route("/sharing/imports/{id}/plex/refresh", post(plex_refresh))
        .merge(super::shared_library::admin_library_router(state))
        .layer(axum::middleware::from_fn(private_response))
}
pub(crate) fn peer_router(state: AppState) -> Router {
    Router::new()
        .route("/sharing/v1/identity", get(identity))
        .route("/sharing/v1/claims", post(claim))
        .route("/sharing/v1/grant", get(grant))
        .route("/sharing/v1/grant/end", post(end_grant))
        .route("/sharing/v1/endpoints", get(peer_manifest))
        .route("/sharing/v1/grant/rotation", post(rotate))
        .route("/sharing/v1/grant/rotation/{id}", get(rotation_status))
        .merge(super::shared_library::peer_router(state.clone()))
        .merge(super::shared_playback::peer_router(state.clone()))
        .merge(super::shared_source_assets::peer_router(state.clone()))
        .merge(super::shared_source_playback::peer_router(state.clone()))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            peer_guard,
        ))
        .route_layer(axum::middleware::from_fn(
            super::shared_source_playback::observe_source_start,
        ))
        .fallback(peer_fallback)
        .layer(axum::middleware::from_fn(private_response))
        .with_state(state)
}
async fn private_response(mut request: Request<Body>, next: Next) -> Response {
    if let Some(value) = request.headers_mut().get_mut(header::AUTHORIZATION) {
        value.set_sensitive(true);
    }
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}
async fn peer_fallback(uri: Uri) -> ApiError {
    if uri.path().strip_prefix("/sharing/").is_some_and(|p| {
        p.split('/')
            .next()
            .is_some_and(|v| v.starts_with('v') && v != "v1")
    }) {
        failure(StatusCode::UPGRADE_REQUIRED, "sharing_protocol_unsupported")
    } else {
        failure(StatusCode::NOT_FOUND, "sharing_not_found")
    }
}
async fn peer_guard(
    State(state): State<AppState>,
    mut request: Request<Body>,
    next: Next,
) -> Response {
    if let Some(value) = request.headers_mut().get_mut(header::AUTHORIZATION) {
        value.set_sensitive(true);
    }
    if let Some(value) = request.headers_mut().get_mut("cinemashare-viewer") {
        value.set_sensitive(true);
    }
    let _permit = match PEER_REQUESTS.try_acquire() {
        Ok(permit) => permit,
        Err(_) => {
            return failure(StatusCode::TOO_MANY_REQUESTS, "sharing_capacity").into_response()
        }
    };
    let cleanup_end = request.method() == axum::http::Method::POST
        && request
            .extensions()
            .get::<axum::extract::MatchedPath>()
            .is_some_and(|p| {
                p.as_str() == "/sharing/v1/items/{item}/files/{file}/sessions/{request}/end"
            });
    // This exception exposes only exact retained physical cleanup; the End
    // handler independently authenticates its previously owned full recipe.
    if !cleanup_end {
        match crate::sharing::enabled(state.store.as_ref()).await {
            Ok(true) => {}
            Ok(false) => {
                return failure(StatusCode::SERVICE_UNAVAILABLE, "sharing_disabled").into_response()
            }
            Err(error) => return authority(error).into_response(),
        }
    }
    let route = request
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .cloned();
    let route = route.as_ref().map(|path| path.as_str());
    let deadline = peer_deadline(route);
    match tokio::time::timeout(deadline, next.run(request)).await {
        Ok(response) => response,
        Err(_) => {
            // The registered route, never the request's own path.
            tracing::warn!(
                target: "plurx::sharing",
                stage = "peer_guard.deadline",
                route = route.unwrap_or("unmatched"),
                deadline_ms = deadline.as_millis(),
                "Source peer request outlived its route deadline"
            );
            failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "sharing_authority_unavailable",
            )
            .into_response()
        }
    }
}
/// How long the peer guard lets a registered route run. It is the outer bound:
/// a route whose handler budgets its own work must be named here with more
/// than that budget, or the guard ends the work first.
fn peer_deadline(route: Option<&str>) -> Duration {
    match route {
        Some(
            "/sharing/v1/items/{item}/files/{file}/decision"
            | "/sharing/v1/items/{item}/files/{file}/sessions/{request}/status"
            | "/sharing/v1/items/{item}/files/{file}/sessions/{request}/vod-status",
        ) => Duration::from_secs(10),
        Some(
            "/sharing/v1/items/{item}/files/{file}/sessions"
            | "/sharing/v1/items/{item}/files/{file}/sessions/{request}/end",
        ) => Duration::from_secs(310),
        // Both give their own work 25 s; a receiver waits 30 s for the head.
        Some(
            "/sharing/v1/items/{item}/files/{file}/sessions/{request}/resources"
            | "/sharing/v1/items/{item}/files/{file}/sessions/{request}/direct",
        ) => Duration::from_secs(30),
        Some(path) if super::shared_source_assets::ROUTES.contains(&path) => {
            Duration::from_secs(30)
        }
        Some("/sharing/v1/items/{item}/files/{file}/sessions/{request}/control") => {
            crate::sharing::control_wire::SOURCE_CONTROL_PEER_BUDGET
        }
        Some("/sharing/v1/art/{resource}") => super::shared_artwork::SOURCE_GUARD,
        _ => Duration::from_secs(3),
    }
}
async fn name(state: &AppState) -> Result<String, ApiError> {
    let name = state
        .store
        .get_setting(keys::SERVER_NAME)
        .await
        .map_err(authority)?
        .unwrap_or_else(|| "Cinema".into());
    if name.len() > 128 || name.chars().any(char::is_control) {
        return Ok("Cinema".into());
    }
    Ok(name)
}
async fn identity(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let source = state
        .store
        .sharing_identity(clock_ms())
        .await
        .map_err(authority)?;
    Ok(Json(
        json!({"server_id":source.server_id,"catalogue_epoch":source.catalogue_epoch,"name":name(&state).await?,"protocol_min":1,"protocol_max":1,"features":crate::sharing_client::SOURCE_FEATURES}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimRequest {
    #[serde(deserialize_with = "canonical_uuid")]
    invitation_id: Uuid,
    #[serde(deserialize_with = "wire_secret")]
    invitation_secret: Secret,
    #[serde(deserialize_with = "canonical_uuid")]
    claim_id: Uuid,
    #[serde(deserialize_with = "canonical_uuid")]
    recipient_server_id: Uuid,
    recipient_name: String,
    #[serde(deserialize_with = "wire_secret")]
    grant_credential: Secret,
}
async fn claim(State(state): State<AppState>, raw: Body) -> Result<Json<Value>, ApiError> {
    let c: ClaimRequest = bounded_body(raw, PEER_BODY_LIMIT).await?;
    if c.recipient_name.len() > 128 || c.recipient_name.chars().any(char::is_control) {
        return Err(invalid());
    }
    let result = state
        .store
        .claim_share(ShareClaim {
            invitation_id: c.invitation_id,
            invitation_hash: secret_hash(SecretDomain::Invitation, &c.invitation_secret),
            claim_id: c.claim_id,
            grant_id: Uuid::new_v4(),
            recipient_server_id: c.recipient_server_id,
            recipient_name: c.recipient_name,
            credential_hash: secret_hash(SecretDomain::Grant, &c.grant_credential),
            now_ms: clock_ms(),
        })
        .await
        .map_err(authority)?;
    match result {
        ClaimOutcome::Created(g) | ClaimOutcome::Replay(g) => Ok(Json(
            json!({"grant_id":g.id,"state":g.state,"pending_expires_at_ms":g.pending_expires_at_ms,"protocol_min":1,"protocol_max":1}),
        )),
        ClaimOutcome::Consumed => Err(failure(StatusCode::CONFLICT, "invitation_consumed")),
        ClaimOutcome::Expired => Err(failure(StatusCode::GONE, "sharing_expired")),
        ClaimOutcome::Cancelled | ClaimOutcome::NotFound => {
            Err(failure(StatusCode::NOT_FOUND, "sharing_not_found"))
        }
        ClaimOutcome::Capacity => Err(failure(StatusCode::TOO_MANY_REQUESTS, "sharing_capacity")),
    }
}
async fn own_grant(state: &AppState, headers: &HeaderMap) -> Result<ExportSummary, ApiError> {
    let secret = credential(headers)?;
    state
        .store
        .sharing_grant_status(&secret_hash(SecretDomain::Grant, &secret))
        .await
        .map_err(authority)?
        .ok_or_else(|| failure(StatusCode::UNAUTHORIZED, "sharing_peer_auth_failed"))
}
async fn grant(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let summary = own_grant(&state, &headers).await?;
    let expired = summary.grant.state == GrantState::Pending
        && summary.grant.pending_expires_at_ms <= clock_ms();
    let mut value = serde_json::to_value(&summary.grant).map_err(|_| invalid())?;
    if expired {
        value["state"] = json!("expired");
    }
    value["pairing_code"] = json!(summary.pairing_code);
    value["protocol_min"] = json!(1);
    value["protocol_max"] = json!(1);
    // Media capabilities are advertised only once S4/S5 implement them.
    value["supported_media"] = json!([]);
    Ok(Json(value))
}
/// The recipient ended its import. Idempotent: an already ended grant answers
/// the same, so a receiver retrying a lost reply converges.
async fn end_grant(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let secret = credential(&headers)?;
    let hash = secret_hash(SecretDomain::Grant, &secret);
    let summary = state
        .store
        .sharing_grant_status(&hash)
        .await
        .map_err(authority)?;
    match state
        .store
        .end_share_by_recipient(&hash, clock_ms())
        .await
        .map_err(authority)?
    {
        RecipientEndOutcome::Ended => {
            let name = summary.map(|s| s.recipient_name).unwrap_or_default();
            tracing::info!(target: "plurx::sharing", "{name} stopped using the libraries you shared with them");
            Ok(Json(json!({"ended":true})))
        }
        RecipientEndOutcome::AlreadyEnded => Ok(Json(json!({"ended":true}))),
        RecipientEndOutcome::NotFound => Err(failure(
            StatusCode::UNAUTHORIZED,
            "sharing_peer_auth_failed",
        )),
    }
}
/// The addresses this recipient can read: one from before longer lists refuses
/// a longer one as a whole, and with it the share's every refresh.
fn readable_endpoints(mut endpoints: Vec<Endpoint>, headers: &HeaderMap) -> Vec<Endpoint> {
    use crate::sharing_client::{ENDPOINTS_HEADER, ENDPOINTS_HEADER_VALUE};
    let any = headers
        .get(ENDPOINTS_HEADER)
        .is_some_and(|value| value == ENDPOINTS_HEADER_VALUE);
    if !any {
        endpoints.truncate(plurx_core::sharing::OLDER_CINEMA_ENDPOINTS);
    }
    endpoints
}
async fn peer_manifest(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let secret = credential(&headers)?;
    if !matches!(
        state
            .store
            .authorize_share(&secret_hash(SecretDomain::Grant, &secret), None, clock_ms())
            .await
            .map_err(authority)?,
        Authorization::Allowed(_)
    ) {
        return Err(failure(
            StatusCode::UNAUTHORIZED,
            "sharing_peer_auth_failed",
        ));
    }
    let identity = state
        .store
        .sharing_identity(clock_ms())
        .await
        .map_err(authority)?;
    let manifest = state
        .store
        .sharing_endpoint_manifest()
        .await
        .map_err(authority)?
        .ok_or_else(|| {
            failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "sharing_endpoints_unavailable",
            )
        })?;
    Ok(Json(
        json!({"server_id":identity.server_id,"catalogue_epoch":identity.catalogue_epoch,"revision":manifest.revision,"endpoints":readable_endpoints(manifest.endpoints, &headers)}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RotationRequest {
    #[serde(deserialize_with = "canonical_uuid")]
    request_id: Uuid,
    #[serde(deserialize_with = "wire_secret")]
    grant_credential: Secret,
}
async fn rotate(
    State(state): State<AppState>,
    headers: HeaderMap,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let current = credential(&headers)?;
    let hash = secret_hash(SecretDomain::Grant, &current);
    let grant = match state
        .store
        .authorize_share(&hash, None, clock_ms())
        .await
        .map_err(authority)?
    {
        Authorization::Allowed(g) => g,
        _ => {
            return Err(failure(
                StatusCode::UNAUTHORIZED,
                "sharing_peer_auth_failed",
            ))
        }
    };
    let r: RotationRequest = bounded_body(raw, PEER_BODY_LIMIT).await?;
    mutation(
        state
            .store
            .rotate_share(
                grant.id,
                r.request_id,
                &hash,
                &secret_hash(SecretDomain::Grant, &r.grant_credential),
                clock_ms(),
            )
            .await
            .map_err(authority)?,
    )
}
async fn rotation_status(
    State(state): State<AppState>,
    Path(request): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let secret = credential(&headers)?;
    let confirmed = state
        .store
        .share_rotation_status(
            query_id(query.as_deref(), "grant_id")?.ok_or_else(invalid)?,
            id(&request)?,
            &secret_hash(SecretDomain::Grant, &secret),
            clock_ms(),
        )
        .await
        .map_err(authority)?;
    if !confirmed {
        return Err(failure(StatusCode::NOT_FOUND, "sharing_rotation_not_found"));
    }
    Ok(Json(json!({"confirmed":true})))
}
async fn settings(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        json!({"enabled":crate::sharing::enabled(state.store.as_ref()).await.map_err(authority)?}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsRequest {
    enabled: bool,
}
async fn save_settings(
    _admin: AdminUser,
    State(state): State<AppState>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let update: SettingsRequest = body(raw).await?;
    state
        .store
        .put_setting(
            keys::SHARING_ENABLED,
            if update.enabled { "1" } else { "0" },
        )
        .await
        .map_err(authority)?;
    state.sharing.enablement_written(update.enabled);
    Ok(Json(json!({"enabled":update.enabled})))
}
async fn status(_admin: AdminUser, State(state): State<AppState>) -> Json<Value> {
    // Transport state belongs to this process; a healthy peer is not evidence
    // that another cluster member has a key, listener or qualified route.
    let mut status = serde_json::to_value(state.sharing.status())
        .expect("sharing status contains only JSON-compatible fields");
    let object = status.as_object_mut().expect("sharing status is an object");
    object.insert("node_id".into(), json!(state.node_id));
    object.insert("observed_at_ms".into(), json!(clock_ms()));
    object.insert("observation_scope".into(), json!("local_node"));
    Json(status)
}
async fn manifest(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        json!({"manifest":state.store.sharing_endpoint_manifest().await.map_err(authority)?}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestRequest {
    expected_revision: i64,
    endpoints: Vec<Endpoint>,
}
async fn every_member_reads(state: &AppState, endpoints: &[Endpoint]) -> Result<(), ApiError> {
    if endpoints.len() > plurx_core::sharing::OLDER_CINEMA_ENDPOINTS
        && !crate::sharing_handoff::every_member_records_its_address(state).await
    {
        return Err(ApiError::typed(
            StatusCode::CONFLICT,
            "sharing_cluster_outdated",
            "A server in this cluster runs an older Cinema, which reads at most four addresses. Update it first.".to_owned(),
        ));
    }
    Ok(())
}
async fn save_manifest(
    _admin: AdminUser,
    State(state): State<AppState>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let update: ManifestRequest = body(raw).await?;
    validate_endpoints(&update.endpoints).map_err(|_| invalid())?;
    if update.expected_revision < 0 {
        return Err(invalid());
    }
    every_member_reads(&state, &update.endpoints).await?;
    mutation(
        state
            .store
            .set_sharing_endpoint_manifest(update.expected_revision, update.endpoints)
            .await
            .map_err(authority)?,
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InvitationRequest {
    library_ids: Vec<SourceId>,
    ttl_seconds: Option<i64>,
    #[serde(default = "external_by_default")]
    include_network: bool,
    /// The recipient runs a Cinema from before longer address lists, which
    /// refuses an invitation with more: it carries only the first ones.
    #[serde(default)]
    older_recipient: bool,
}
fn external_by_default() -> bool {
    true
}
fn library_ids(ids: Vec<SourceId>) -> Result<Vec<i64>, ApiError> {
    if ids.len() > MAX_LIBRARIES {
        return Err(invalid());
    }
    let ids: Vec<i64> = ids
        .into_iter()
        .map(|id| id.as_str().parse().map_err(|_| invalid()))
        .collect::<Result<_, _>>()?;
    let distinct: std::collections::HashSet<_> = ids.iter().copied().collect();
    if ids.iter().any(|id| *id < 0) || distinct.len() != ids.len() {
        return Err(invalid());
    }
    Ok(ids)
}
async fn invite(
    _admin: AdminUser,
    State(state): State<AppState>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let request: InvitationRequest = body(raw).await?;
    let ttl = request.ttl_seconds.unwrap_or(86400);
    if !(1..=MAX_INVITATION_TTL_MS / 1000).contains(&ttl) {
        return Err(invalid());
    }
    let libraries = library_ids(request.library_ids)?;
    if libraries.is_empty() {
        return Err(invalid());
    }
    for id in &libraries {
        let library = state
            .store
            .get_library(*id)
            .await
            .map_err(authority)?
            .ok_or_else(invalid)?;
        if !matches!(
            library.kind,
            plurx_core::domain::LibraryKind::Movies | plurx_core::domain::LibraryKind::Shows
        ) {
            return Err(invalid());
        }
    }
    let now = clock_ms();
    let secret = new_secret().map_err(authority)?;
    let identity = state.store.sharing_identity(now).await.map_err(authority)?;
    let endpoints = state
        .store
        .sharing_endpoint_manifest()
        .await
        .map_err(authority)?
        .ok_or_else(|| failure(StatusCode::CONFLICT, "sharing_endpoints_unavailable"))?
        .endpoints;
    let mut endpoints = crate::sharing_host::invitation_endpoints(&state, endpoints)
        .await
        .map_err(authority)?;
    if request.older_recipient {
        endpoints.truncate(plurx_core::sharing::OLDER_CINEMA_ENDPOINTS);
    }
    let invite = Invitation {
        identity,
        name: name(&state).await?,
        endpoints,
        id: Uuid::new_v4(),
        secret,
        expires_at_ms: now.checked_add(ttl * 1000).ok_or_else(invalid)?,
    };
    let mut blob = invite.encode().map_err(|_| invalid())?;
    let _created = mutation(
        state
            .store
            .create_share_invitation(InvitationRecord {
                id: invite.id,
                token_hash: secret_hash(SecretDomain::Invitation, &invite.secret),
                library_ids: libraries,
                created_at_ms: now,
                expires_at_ms: invite.expires_at_ms,
            })
            .await
            .map_err(authority)?,
    )?;
    let invitation_id = invite.id;
    let expires_at_ms = invite.expires_at_ms;
    if request.include_network {
        match crate::sharing_network::issue(&state, invite).await {
            Ok(combined) => blob = combined,
            Err(code) => {
                state
                    .store
                    .cancel_share_invitation(invitation_id)
                    .await
                    .map_err(authority)?;
                let status = match code {
                    crate::sharing_network::HOLDER_UNREACHABLE => StatusCode::SERVICE_UNAVAILABLE,
                    _ => StatusCode::CONFLICT,
                };
                return Err(failure(status, code));
            }
        }
    }
    // The small text a QR code carries. Absent when it could not restore this
    // invitation exactly; clients then draw the invitation text itself.
    let qr = ConnectionInvitation::parse(&blob)
        .ok()
        .and_then(|invitation| plurx_core::sharing_invitation_pack::pack(&invitation));
    let mut created =
        json!({"id":invitation_id,"invitation":blob.expose(),"expires_at_ms":expires_at_ms});
    if let Some(qr) = qr {
        created["invitation_qr"] = json!(qr.expose());
    }
    Ok(Json(created))
}
async fn open_invitations(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let invitations = state
        .store
        .sharing_open_invitations(clock_ms())
        .await
        .map_err(authority)?;
    Ok(Json(json!({"invitations":invitations})))
}
async fn cancel_invite(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
) -> Result<Json<Value>, ApiError> {
    state
        .store
        .cancel_share_invitation(id(&value)?)
        .await
        .map_err(authority)?;
    Ok(Json(json!({"cancelled":true})))
}
async fn exports(
    _admin: AdminUser,
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let after = query_id(query.as_deref(), "after")?;
    let mut exports = state
        .store
        .sharing_exports(after)
        .await
        .map_err(authority)?;
    let next = if exports.len() > 32 {
        exports.truncate(32);
        exports.last().map(|e| e.grant.id)
    } else {
        None
    };
    // Ended grants are never list rows. A grant the recipient ended is shown
    // once as a notice until the owner dismisses it (DELETE).
    let ended = if after.is_none() {
        state
            .store
            .sharing_recipient_ended_exports()
            .await
            .map_err(authority)?
    } else {
        Vec::new()
    };
    Ok(Json(json!({"exports":exports,"next":next,"ended":ended})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovalRequest {
    expected_mutation_generation: i64,
    pairing_code: String,
}
async fn approve(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let grant_id = id(&value)?;
    let request: ApprovalRequest = body(raw).await?;
    if request.expected_mutation_generation < 1 || request.pairing_code.len() != 16 {
        return Err(invalid());
    }
    let previous = Uuid::from_u128(grant_id.as_u128().checked_sub(1).ok_or_else(invalid)?);
    let grant = state
        .store
        .sharing_exports(Some(previous))
        .await
        .map_err(authority)?
        .into_iter()
        .find(|e| e.grant.id == grant_id)
        .ok_or_else(|| failure(StatusCode::NOT_FOUND, "sharing_not_found"))?;
    if request.pairing_code != grant.pairing_code {
        return Err(failure(
            StatusCode::CONFLICT,
            "sharing_pairing_code_mismatch",
        ));
    }
    mutation(
        state
            .store
            .approve_share(grant_id, request.expected_mutation_generation, clock_ms())
            .await
            .map_err(authority)?,
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScopeRequest {
    expected_mutation_generation: i64,
    library_ids: Vec<SourceId>,
}
async fn scope(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let request: ScopeRequest = body(raw).await?;
    if request.expected_mutation_generation < 1 {
        return Err(invalid());
    }
    mutation(
        state
            .store
            .share_scope(
                id(&value)?,
                request.expected_mutation_generation,
                library_ids(request.library_ids)?,
                clock_ms(),
            )
            .await
            .map_err(authority)?,
    )
}
async fn revoke(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let grant_id = id(&value)?;
    let previous = Uuid::from_u128(grant_id.as_u128().saturating_sub(1));
    let live = state
        .store
        .sharing_exports(Some(previous))
        .await
        .map_err(authority)?
        .into_iter()
        .find(|e| e.grant.id == grant_id);
    state
        .store
        .revoke_share(grant_id, clock_ms())
        .await
        .map_err(authority)?;
    if let Some(export) = live {
        tracing::info!(target: "plurx::sharing", "Deleted the share with {}", export.recipient_name);
    }
    Ok(Json(json!({"revoked":true})))
}
async fn imports(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    // Deleted imports are hidden; one the Source ended is a notice until the
    // owner dismisses it (DELETE), never a row.
    let summaries = state.store.sharing_imports().await.map_err(authority)?;
    let mut imports = Vec::with_capacity(summaries.len());
    let mut ended = Vec::new();
    for summary in summaries {
        match summary.state.as_str() {
            "claiming" | "pending" | "active" => {
                imports.push(import_status(&state, summary.id).await?)
            }
            "revoked" => ended.push(json!({"id":summary.id,"source_name":summary.source_name})),
            _ => {}
        }
    }
    Ok(Json(json!({"imports":imports,"ended":ended})))
}
async fn assignment_snapshot(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
) -> Result<Json<ImportAssignmentSnapshot>, ApiError> {
    state
        .store
        .sharing_import_assignments(id(&value)?)
        .await
        .map_err(authority)?
        .map(Json)
        .ok_or_else(|| failure(StatusCode::NOT_FOUND, "sharing_not_found"))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AssignmentGroup {
    library_id: SourceId,
    user_ids: Vec<i64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AssignmentsRequest {
    expected_assignment_generation: i64,
    assignments: Vec<AssignmentGroup>,
}
async fn assignments(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let request: AssignmentsRequest = body(raw).await?;
    if request.expected_assignment_generation < 1
        || request.assignments.len() > MAX_LIBRARIES
        || request
            .assignments
            .iter()
            .any(|group| group.user_ids.len() > 256)
    {
        return Err(invalid());
    }
    let assignments = request
        .assignments
        .into_iter()
        .flat_map(|group| {
            group.user_ids.into_iter().map(move |user_id| Assignment {
                library_id: group.library_id.clone(),
                user_id,
            })
        })
        .collect::<Vec<Assignment>>();
    let import_id = id(&value)?;
    // A Plex server shared with (not owned by) the importing account may be
    // assigned to anyone (T4c): each viewer reads and plays it with their
    // own linked Plex account, sees what Plex shares with that account, and
    // without such a link is asked to link one, never shown the importer's.
    let outcome = state
        .store
        .assign_share_viewers(
            import_id,
            request.expected_assignment_generation,
            assignments.clone(),
            clock_ms(),
        )
        .await
        .map_err(authority)?;
    if outcome == MutationOutcome::Applied {
        // A viewer whose library was unassigned stops playing now; their
        // next renewal would refuse anyway.
        state
            .sharing
            .plex_sessions
            .end_unassigned(import_id, &assignments);
    }
    mutation(outcome)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportEndpointsRequest {
    expected_endpoint_generation: i64,
    endpoints: Vec<Endpoint>,
    #[serde(default)]
    confirm_new_pins: bool,
}
fn plex_import_error(error: crate::plex_source::imports::PlexImportError) -> ApiError {
    use crate::plex_source::imports::PlexImportError as E;
    let (status, code) = match &error {
        E::NotLinked => (StatusCode::CONFLICT, "plex_account_not_linked"),
        E::Rejected => (StatusCode::CONFLICT, "plex_token_rejected"),
        E::NotFound => (StatusCode::NOT_FOUND, "plex_server_not_found"),
        E::NoConnection => (StatusCode::CONFLICT, "plex_no_usable_connection"),
        E::AlreadyImported(_) => (StatusCode::CONFLICT, "sharing_already_imported"),
        E::NotImporter => (StatusCode::CONFLICT, "plex_refresh_not_importer"),
        E::Rebuilt => (StatusCode::CONFLICT, "plex_server_rebuilt"),
        E::Conflict => (StatusCode::CONFLICT, "sharing_import_inactive"),
        E::Capacity => (StatusCode::TOO_MANY_REQUESTS, "sharing_capacity"),
        E::Unreachable | E::Unsupported | E::Store => {
            let code = match error {
                E::Unreachable => "plex_server_unreachable",
                E::Unsupported => "plex_cluster_unsupported",
                _ => "sharing_unavailable",
            };
            return ApiError::TypedRetry {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code,
                message: error.to_string(),
                retry_after_seconds: 5,
            };
        }
    };
    ApiError::typed(status, code, error.to_string())
}
/// GET /api/v1/sharing/plex/servers — the Plex servers the calling admin's
/// linked account can see, each with its import if any.
async fn plex_servers(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let servers = crate::plex_source::imports::servers(&state, admin.id)
        .await
        .map_err(plex_import_error)?;
    Ok(Json(json!({ "servers": servers })))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlexImportRequest {
    client_identifier: String,
}
/// POST /api/v1/sharing/imports/plex — import (or bring back) a Plex server
/// the calling admin's account can see.
async fn plex_import(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let request: PlexImportRequest = body(raw).await?;
    if !(1..=128).contains(&request.client_identifier.len())
        || request.client_identifier.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    let id = crate::plex_source::imports::import(&state, admin.id, &request.client_identifier)
        .await
        .map_err(plex_import_error)?;
    Ok(Json(import_status(&state, id).await?))
}
/// POST /api/v1/sharing/imports/{id}/plex/refresh — new token and
/// connections from the importing account's current view of the server.
async fn plex_refresh(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let import_id = id(&value)?;
    crate::plex_source::imports::refresh(&state, admin.id, import_id)
        .await
        .map_err(plex_import_error)?;
    Ok(Json(import_status(&state, import_id).await?))
}
/// Endpoints and re-pairing are the Cinema peer protocol; a Plex import has
/// neither (Plex plan §3.4).
fn cinema_import(import: &plurx_core::sharing::ImportSummary) -> Result<(), ApiError> {
    if import.kind == plurx_core::sharing::ImportKind::Cinema {
        Ok(())
    } else {
        Err(failure(StatusCode::CONFLICT, "sharing_plex_import"))
    }
}

async fn import_endpoints(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let request: ImportEndpointsRequest = body(raw).await?;
    if request.expected_endpoint_generation < 1 {
        return Err(invalid());
    }
    validate_endpoints(&request.endpoints).map_err(|_| invalid())?;
    every_member_reads(&state, &request.endpoints).await?;
    let import_id = id(&value)?;
    let import = state
        .store
        .sharing_import(import_id)
        .await
        .map_err(authority)?
        .ok_or_else(|| failure(StatusCode::NOT_FOUND, "sharing_not_found"))?;
    cinema_import(&import.summary)?;
    if !request.confirm_new_pins
        && request.endpoints.iter().any(|new| {
            !import
                .summary
                .endpoints
                .iter()
                .any(|old| old.spki_sha256 == new.spki_sha256)
        })
    {
        return Err(failure(
            StatusCode::CONFLICT,
            "sharing_pin_confirmation_required",
        ));
    }
    mutation(
        state
            .store
            .set_sharing_import_endpoints(
                import_id,
                request.expected_endpoint_generation,
                request.endpoints,
                None,
                clock_ms(),
            )
            .await
            .map_err(authority)?,
    )
}
async fn disconnect(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let import_id = id(&value)?;
    let before = state
        .store
        .sharing_import(import_id)
        .await
        .map_err(authority)?;
    state
        .store
        .disable_share_import(import_id, clock_ms())
        .await
        .map_err(authority)?;
    // A disabled import's Plex playback ends now, not at its next renewal.
    state.sharing.plex_sessions.end_for_import(import_id);
    if let Some(before) = before.filter(|i| i.summary.state != "disabled") {
        crate::sharing_first_viewer::forget(&state, &before.summary).await;
        if before.summary.state != "revoked" {
            tracing::info!(target: "plurx::sharing", "Deleted the share from {}", before.summary.source_name);
        }
        // The claim loop owns the end outbox; wake it so the Source is told now.
        state.sharing.wake_claims();
    }
    Ok(Json(json!({"disabled":true})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShareNameRequest {
    expected_name: String,
    name: String,
}
/// The trimmed new label, or a refusal; both directions use the same rule.
fn share_name(request: &ShareNameRequest) -> Result<&str, ApiError> {
    let name = request.name.trim();
    if name.is_empty()
        || name.len() > 128
        || name.chars().any(char::is_control)
        || request.expected_name.len() > 128
        || request.expected_name.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    Ok(name)
}
async fn export_name(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let request: ShareNameRequest = body(raw).await?;
    let name = share_name(&request)?;
    mutation(
        state
            .store
            .rename_share_export(id(&value)?, &request.expected_name, name, clock_ms())
            .await
            .map_err(authority)?,
    )
}
async fn import_name(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let request: ShareNameRequest = body(raw).await?;
    let name = share_name(&request)?;
    mutation(
        state
            .store
            .rename_share_import(id(&value)?, &request.expected_name, name, clock_ms())
            .await
            .map_err(authority)?,
    )
}

pub(crate) fn peer_error_code(error: &crate::sharing_client::PeerError) -> &'static str {
    use crate::sharing_client::PeerError;
    match error {
        PeerError::IdentityMismatch => "sharing_identity_mismatch",
        PeerError::ProtocolUnsupported => "sharing_protocol_unsupported",
        PeerError::Authentication => "sharing_peer_auth_failed",
        PeerError::InvalidResponse => "sharing_invalid_peer_response",
        PeerError::Unavailable
        | PeerError::Rejected(_)
        | PeerError::Busy { .. }
        | PeerError::StartNotPrepared { .. }
        | PeerError::StartNotYet { .. }
        | PeerError::DolbyVisionUnsupported
        | PeerError::SourceRefused { .. }
        | PeerError::SourceFailed { .. }
        | PeerError::DirectSourceFailed { .. }
        | PeerError::ViewerAccount(_) => "sharing_peer_unavailable",
    }
}
fn peer_error(error: crate::sharing_client::PeerError) -> ApiError {
    failure(StatusCode::BAD_GATEWAY, peer_error_code(&error))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportRequest {
    #[serde(deserialize_with = "invitation_secret")]
    invitation: Secret,
    endpoint_overrides: Option<Vec<Endpoint>>,
    #[serde(default)]
    name: Option<String>,
}
fn invitation_secret<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Secret, D::Error> {
    String::deserialize(deserializer).map(Secret::from_cleartext)
}
async fn verified_import(
    state: &AppState,
    request: ImportRequest,
    import_id: Uuid,
) -> Result<NewImport, ApiError> {
    use plurx_core::secrets::SharingSecretPurpose;
    let local_name = request
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    if local_name.is_some_and(|name| name.len() > 128 || name.chars().any(char::is_control)) {
        return Err(invalid());
    }
    if !crate::sharing::enabled(state.store.as_ref())
        .await
        .map_err(authority)?
    {
        return Err(failure(StatusCode::SERVICE_UNAVAILABLE, "sharing_disabled"));
    }
    let combined = ConnectionInvitation::parse(&request.invitation).map_err(|_| invalid())?;
    let mut invitation = Invitation::parse(&combined.invitation).map_err(|_| invalid())?;
    let now = clock_ms();
    if invitation.expires_at_ms <= now {
        return Err(failure(StatusCode::GONE, "sharing_expired"));
    }
    // The source issues invitations for at most seven days. Reject impossible
    // deadlines before DNS or TLS, with a small allowance for clock skew.
    if invitation.expires_at_ms > now.saturating_add(7 * 86400 * 1000 + 5 * 60 * 1000) {
        return Err(invalid());
    }
    let claim_deadline_ms = invitation
        .expires_at_ms
        .checked_add(PENDING_TTL_MS)
        .ok_or_else(invalid)?;
    if let Some(endpoints) = request.endpoint_overrides {
        validate_endpoints(&endpoints).map_err(|_| invalid())?;
        if endpoints.iter().any(|new| {
            !invitation
                .endpoints
                .iter()
                .any(|old| old.spki_sha256 == new.spki_sha256)
        }) {
            return Err(failure(
                StatusCode::CONFLICT,
                "sharing_pin_confirmation_required",
            ));
        }
        invitation.endpoints = endpoints;
    }
    let (_peer, source) = match crate::sharing_client::PeerConnection::verified(
        &state.sharing,
        &invitation.endpoints,
        &invitation.identity,
    )
    .await
    {
        Ok(verified) => verified,
        Err(error) => {
            // Say why, not only that it failed: the same check the import
            // form runs, so a legacy invitation gets an actionable answer.
            let diagnosis = crate::sharing_diagnosis::diagnose_failure(
                state,
                &invitation.endpoints,
                &invitation.identity,
                &error,
            )
            .await;
            crate::sharing_diagnosis::log(&diagnosis, "import", &import_id);
            return Err(ApiError::typed_detail(
                StatusCode::BAD_GATEWAY,
                peer_error_code(&error),
                diagnosis.summary.clone(),
                json!({"diagnosis":diagnosis}),
            ));
        }
    };
    let local = state
        .store
        .sharing_identity(clock_ms())
        .await
        .map_err(authority)?;
    if local.server_id == source.server_id {
        return Err(failure(StatusCode::CONFLICT, "sharing_self_import"));
    }
    let started = clock_ms();
    let credential = new_secret().map_err(authority)?;
    let credential = crate::sharing::ImportCredential::encode(
        &credential,
        invitation.id,
        started,
        &name(state).await?,
        claim_deadline_ms,
        None,
    )
    .map_err(authority)?;
    // Another member may finish the claim with the saved invitation.
    invitation.endpoints =
        crate::sharing_handoff::storable_endpoints(state, invitation.endpoints).await;
    let blob = invitation.encode().map_err(|_| invalid())?;
    let credential = state
        .sharing
        .key
        .seal_sharing(
            SharingSecretPurpose::Credential,
            local.server_id,
            import_id,
            credential.expose(),
        )
        .map_err(|_| {
            failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "sharing_credential_unavailable",
            )
        })?;
    let claim_secret = state
        .sharing
        .key
        .seal_sharing(
            SharingSecretPurpose::Claim,
            local.server_id,
            import_id,
            blob.expose(),
        )
        .map_err(|_| {
            failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "sharing_credential_unavailable",
            )
        })?;
    Ok(NewImport {
        id: import_id,
        source: invitation.identity,
        source_name: local_name.map(str::to_owned).unwrap_or(source.name),
        claim_id: Uuid::new_v4(),
        credential,
        claim_secret,
        endpoints: invitation.endpoints,
        now_ms: started,
    })
}
async fn import_status(state: &AppState, import_id: Uuid) -> Result<Value, ApiError> {
    let import = state
        .store
        .sharing_import(import_id)
        .await
        .map_err(authority)?
        .ok_or_else(|| failure(StatusCode::NOT_FOUND, "sharing_not_found"))?;
    // A Plex import was never paired with a Cinema, so it has no pairing
    // code and no Cinema credential to derive one from.
    if import.summary.kind == plurx_core::sharing::ImportKind::Plex {
        return Ok(json!({"import":import.summary,"pairing_code":null}));
    }
    let local = state
        .store
        .sharing_identity(clock_ms())
        .await
        .map_err(authority)?;
    let credentials =
        crate::sharing::ImportCredential::open(&state.sharing, local.server_id, &import)
            .map_err(authority)?;
    let code = pairing_code(
        import.summary.source_server_id,
        local.server_id,
        credentials.invitation_id,
        import.summary.claim_id,
        &secret_hash(SecretDomain::Grant, &credentials.credential),
    );
    Ok(json!({"import":import.summary,"pairing_code":code}))
}
/// A new invitation from a Source whose share was deleted here or ended by
/// it pairs into that same hidden row (one row per Source identity), as a
/// fresh claim with no old viewers. A live row stays a conflict.
async fn accept_into_ended(
    state: &AppState,
    existing: Uuid,
    request: ImportRequest,
    user: &plurx_core::domain::User,
) -> Result<Json<Value>, ApiError> {
    let conflict = || {
        ApiError::typed_detail(
            StatusCode::CONFLICT,
            "already_imported",
            "Source is already imported",
            json!({"import_id":existing}),
        )
    };
    let Some(hidden) = state
        .store
        .sharing_import(existing)
        .await
        .map_err(authority)?
        .filter(|i| matches!(i.summary.state.as_str(), "disabled" | "revoked"))
    else {
        return Err(conflict());
    };
    // Re-accepting is a new share: it must fit the live limit like any other.
    let live = state
        .store
        .sharing_imports()
        .await
        .map_err(authority)?
        .iter()
        .filter(|i| matches!(i.state.as_str(), "claiming" | "pending" | "active"))
        .count();
    if live >= 32 {
        return Err(failure(StatusCode::TOO_MANY_REQUESTS, "sharing_capacity"));
    }
    // A share the Source ended still holds its viewers until dismissed:
    // dismiss it first, so only whoever accepts the new share is assigned.
    if hidden.summary.state == "revoked" {
        state
            .store
            .disable_share_import(existing, clock_ms())
            .await
            .map_err(authority)?;
    }
    // An undelivered end of the old grant goes first. A transient failure
    // refuses the re-accept (nothing else changed; try again), so the old
    // grant is never orphaned. A Source too old to accept the end keeps its
    // grant until its owner deletes it, and the log says so.
    let hidden = state
        .store
        .sharing_import(existing)
        .await
        .map_err(authority)?
        .ok_or_else(conflict)?;
    if hidden.summary.remote_grant_id.is_some() {
        match state
            .sharing
            .deliver_import_end(state, hidden.clone())
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                tracing::warn!(target: "plurx::sharing", "{} runs an older Cinema that cannot be told the previous share ended; it stays listed there until its owner deletes it", hidden.summary.source_name)
            }
            Err(error) => return Err(peer_error(error)),
        }
    }
    let name = request
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_owned);
    let import = verified_import(state, request, existing).await?;
    let lifecycle = state
        .store
        .sharing_import(existing)
        .await
        .map_err(authority)?
        .ok_or_else(conflict)?
        .summary
        .lifecycle_generation;
    match state
        .store
        .re_pair_share_import(import, lifecycle)
        .await
        .map_err(authority)?
    {
        MutationOutcome::Applied => {}
        _ => return Err(conflict()),
    }
    if let Some(name) = name.filter(|n| *n != hidden.summary.source_name) {
        // A store failure is reported; a lost CAS means another rename of
        // this share won, which is equally fine for the accepted invitation.
        let _renamed: MutationOutcome = state
            .store
            .rename_share_import(existing, &hidden.summary.source_name, &name, clock_ms())
            .await
            .map_err(authority)?;
    }
    crate::sharing_first_viewer::remember(state, existing, user).await;
    if let Some(import) = state
        .store
        .sharing_import(existing)
        .await
        .map_err(authority)?
    {
        let _ = state.sharing.resume_import(state, import).await;
    }
    Ok(Json(import_status(state, existing).await?))
}
async fn create_import(
    AdminUser(user): AdminUser,
    State(state): State<AppState>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let raw = to_bytes(raw, BODY_LIMIT).await.map_err(|_| invalid())?;
    let request = || serde_json::from_slice::<ImportRequest>(&raw).map_err(|_| invalid());
    let import_id = Uuid::new_v4();
    let import = verified_import(&state, request()?, import_id)
        .await
        .inspect_err(|error| {
            tracing::warn!(
                %import_id,
                phase = "verify",
                code = error.code().unwrap_or("sharing_import_failed"),
                "sharing import did not complete"
            );
        })?;
    match state
        .store
        .create_share_import(import)
        .await
        .map_err(authority)?
    {
        ImportOutcome::Capacity => Err(failure(StatusCode::TOO_MANY_REQUESTS, "sharing_capacity")),
        ImportOutcome::AlreadyImported(existing) => {
            accept_into_ended(&state, existing, request()?, &user).await
        }
        ImportOutcome::Created => {
            crate::sharing_first_viewer::remember(&state, import_id, &user).await;
            if let Some(import) = state
                .store
                .sharing_import(import_id)
                .await
                .map_err(authority)?
            {
                if let Err(error) = state.sharing.resume_import(&state, import).await {
                    tracing::warn!(
                        %import_id,
                        phase = "claim",
                        code = peer_error_code(&error),
                        "sharing import retained for claim retry"
                    );
                }
            }
            let status = import_status(&state, import_id).await?;
            tracing::info!(
                %import_id,
                state = status["import"]["state"].as_str().unwrap_or("unknown"),
                "sharing import created"
            );
            Ok(Json(status))
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RePairRequest {
    expected_lifecycle_generation: i64,
    #[serde(deserialize_with = "invitation_secret")]
    invitation: Secret,
    endpoint_overrides: Option<Vec<Endpoint>>,
}
async fn re_pair(
    AdminUser(user): AdminUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let request: RePairRequest = body(raw).await?;
    if request.expected_lifecycle_generation < 1 {
        return Err(invalid());
    }
    let import_id = id(&value)?;
    if let Some(current) = state
        .store
        .sharing_import(import_id)
        .await
        .map_err(authority)?
    {
        cinema_import(&current.summary)?;
    }
    let import = verified_import(
        &state,
        ImportRequest {
            invitation: request.invitation,
            endpoint_overrides: request.endpoint_overrides,
            name: None,
        },
        import_id,
    )
    .await?;
    let before = state
        .store
        .sharing_import(import_id)
        .await
        .map_err(authority)?;
    let _repaired = mutation(
        state
            .store
            .re_pair_share_import(import, request.expected_lifecycle_generation)
            .await
            .map_err(authority)?,
    )?;
    if let Some(before) = before {
        let before = before.summary.assignment_generation;
        crate::sharing_first_viewer::renew(&state, import_id, before, &user).await;
    }
    if let Some(import) = state
        .store
        .sharing_import(import_id)
        .await
        .map_err(authority)?
    {
        let _ = state.sharing.resume_import(&state, import).await;
    }
    Ok(Json(import_status(&state, import_id).await?))
}
async fn rotate_import(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {}
    let _: Request = body(raw).await?;
    let import_id = id(&value)?;
    let import = state
        .store
        .sharing_import(import_id)
        .await
        .map_err(authority)?
        .ok_or_else(|| failure(StatusCode::NOT_FOUND, "sharing_not_found"))?;
    if import.summary.state != "active" {
        return Err(failure(StatusCode::CONFLICT, "sharing_import_inactive"));
    }
    state
        .sharing
        .resume_rotation(&state, import, true)
        .await
        .map_err(peer_error)?;
    Ok(Json(import_status(&state, import_id).await?))
}

async fn network_authorization_status(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    crate::sharing_network::status(&state)
        .await
        .map(Json)
        .map_err(|code| failure(StatusCode::SERVICE_UNAVAILABLE, code))
}
/// Forget one share record the saved key cannot reach. The holder decides
/// that it is stranded, whichever node was asked.
async fn discard_stranded(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
) -> Result<Json<Value>, ApiError> {
    crate::sharing_network::discard(&state, id(&value)?)
        .await
        .map_err(|code| {
            failure(
                match code {
                    "sharing_not_found" => StatusCode::NOT_FOUND,
                    "sharing_authority_unavailable"
                    | crate::sharing_network::HOLDER_UNREACHABLE => StatusCode::SERVICE_UNAVAILABLE,
                    _ => StatusCode::CONFLICT,
                },
                code,
            )
        })?;
    Ok(Json(json!({"discarded":true})))
}
/// Every cluster node's own Tailscale setup; one entry outside a cluster.
async fn nodes(_admin: AdminUser, State(state): State<AppState>) -> Json<Value> {
    Json(crate::sharing_handoff::nodes(&state).await)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NetworkAuthorizationRequest {
    #[serde(deserialize_with = "invitation_secret")]
    token: Secret,
}
async fn network_authorization(
    _admin: AdminUser,
    State(state): State<AppState>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let request: NetworkAuthorizationRequest = body(raw).await?;
    crate::sharing_network::authorization(&state, request.token)
        .await
        .map_err(|code| {
            tracing::warn!(code, "Tailscale account authorization was not saved");
            failure(StatusCode::CONFLICT, code)
        })?;
    tracing::info!("Tailscale account authorization saved on this node");
    Ok(Json(json!({"configured":true})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RouteRequest {
    route: RouteChoice,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RouteChoice {
    Host,
    OwnNode,
}
fn route_failure(code: &'static str) -> ApiError {
    let status = match code {
        "sharing_authority_unavailable" => StatusCode::SERVICE_UNAVAILABLE,
        "sharing_route_storage_unavailable" => StatusCode::INTERNAL_SERVER_ERROR,
        "sharing_route_nothing_to_retire" => StatusCode::NOT_FOUND,
        _ => StatusCode::CONFLICT,
    };
    failure(status, code)
}
/// Choose the Tailscale that carries this server's sharing.
async fn choose_route(
    _admin: AdminUser,
    State(state): State<AppState>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let request: RouteRequest = body(raw).await?;
    let own_node = matches!(request.route, RouteChoice::OwnNode);
    // In a task of its own: a client that goes away must not stop the change
    // between its steps.
    tokio::spawn(async move { crate::sharing_host::choose_route(&state, own_node).await })
        .await
        .unwrap_or(Err("sharing_route_storage_unavailable"))
        .map_err(route_failure)?;
    Ok(Json(json!({"updated":true})))
}
/// End the address this server had on its host's Tailscale.
async fn retire_route(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    tokio::spawn(async move { crate::sharing_host::retire_host_address(&state).await })
        .await
        .unwrap_or(Err("sharing_route_storage_unavailable"))
        .map_err(route_failure)?;
    Ok(Json(json!({"retired":true})))
}
/// Links with which the recipient of an existing share accepts this Cinema's
/// current Tailscale devices. Nothing about the share itself changes.
async fn device_links(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let grant = id(&value)?;
    let mut after = None;
    let invitation = loop {
        let page = state
            .store
            .sharing_exports(after)
            .await
            .map_err(authority)?;
        if let Some(export) = page.iter().find(|export| export.grant.id == grant) {
            break export.invitation_id;
        }
        if page.len() <= 32 {
            return Err(failure(StatusCode::NOT_FOUND, "sharing_not_found"));
        }
        after = Some(page[31].grant.id);
    };
    let links = crate::sharing_network::reshare(&state, invitation)
        .await
        .map_err(|code| {
            let status = match code {
                "sharing_not_found" => StatusCode::NOT_FOUND,
                "sharing_authority_unavailable" | crate::sharing_network::HOLDER_UNREACHABLE => {
                    StatusCode::SERVICE_UNAVAILABLE
                }
                _ => StatusCode::CONFLICT,
            };
            failure(status, code)
        })?;
    Ok(Json(json!(links)))
}
/// Remove this Cinema's own Tailscale device: delete it from the tailnet with
/// the saved API key, then wipe its stored node key, so a copy of the data
/// directory cannot rejoin. Only while sharing is off and the node is stopped.
async fn remove_own_node(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let _owner = state.sharing.own_node_lock.lock().await;
    let chosen = state.sharing.route().0 == crate::sharing_route::Route::OwnNode;
    // After a switch back to the host's Tailscale the device is stopped but
    // still in the tailnet, so it can be removed while sharing stays on.
    if !chosen && !state.sharing.own_node_directory().exists() {
        return Err(failure(StatusCode::NOT_FOUND, "sharing_own_node_absent"));
    }
    // The saved switch, read under the lock the setup loop also holds, and
    // the node observed stopped: turning sharing on cannot race the removal.
    if chosen
        && (!matches!(
            crate::sharing::enabled(state.store.as_ref()).await,
            Ok(false)
        ) || state.sharing.status().host_setup.state
            != crate::sharing_host::SetupState::Disabled)
    {
        return Err(failure(StatusCode::CONFLICT, "sharing_own_node_enabled"));
    }
    // Right after a switch back the node still runs until the next pass.
    if !chosen && state.sharing.status().host_setup.route != Some(state.sharing.route().0) {
        return Err(failure(StatusCode::CONFLICT, "sharing_own_node_enabled"));
    }
    let directory = state.sharing.own_node_directory();
    let device = crate::sharing_host::read_json(&directory.join("device.json"))
        .ok()
        .and_then(|v| v["device"].as_str().map(str::to_owned));
    let device_removed = match device {
        None => true,
        Some(device) => match crate::sharing_handoff::remove_device(&state, &device).await {
            Ok(()) => true,
            // Without a saved key here or on another cluster node, or when
            // the holder does not see this device as this node's own (its
            // name changed with a server rename), the device cannot be removed
            // from here; the owner removes it in the admin console. The local
            // node key is wiped either way, so this copy cannot rejoin.
            Err("sharing_network_authorization_required" | "sharing_handoff_device_mismatch") => {
                false
            }
            Err(code) => return Err(failure(StatusCode::BAD_GATEWAY, code)),
        },
    };
    match std::fs::remove_dir_all(&directory) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(failure(
                StatusCode::INTERNAL_SERVER_ERROR,
                "sharing_own_node_storage_unavailable",
            ))
        }
        _ => {}
    }
    tracing::info!(
        device_removed,
        "Cinema's own Tailscale device removed from this node"
    );
    Ok(Json(json!({"device_removed":device_removed})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectionRequest {
    #[serde(deserialize_with = "invitation_secret")]
    invitation: Secret,
    #[serde(default)]
    probe: bool,
    /// The administrator chose to accept this invitation: accept its Tailscale
    /// device shares with the saved API key. Never set by a repeated check.
    #[serde(default)]
    accept: bool,
}
async fn connection(
    _admin: AdminUser,
    State(state): State<AppState>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let request: ConnectionRequest = body(raw).await?;
    let combined = ConnectionInvitation::parse(&request.invitation).map_err(|_| invalid())?;
    let invite = Invitation::parse(&combined.invitation).map_err(|_| invalid())?;
    let now = clock_ms();
    if invite.expires_at_ms <= now {
        return Err(failure(StatusCode::GONE, "sharing_expired"));
    }
    if invite.expires_at_ms > now.saturating_add(MAX_INVITATION_TTL_MS + 300_000) {
        return Err(invalid());
    }
    let diagnosis = if request.probe || request.accept {
        let diagnosis =
            crate::sharing_diagnosis::diagnose(&state, &invite.endpoints, &invite.identity).await;
        crate::sharing_diagnosis::log(&diagnosis, "invitation", &invite.id);
        Some(diagnosis)
    } else {
        None
    };
    let connected = diagnosis.as_ref().is_some_and(|d| d.connected);
    // The historical fixed codes remain for older clients; `diagnosis` says
    // which stage refused and what to do about it.
    let connection_error = diagnosis
        .as_ref()
        .filter(|d| !d.connected)
        .map(|d| legacy_code(d.outcome));
    if let Some(code) = connection_error {
        tracing::warn!(
            source_server_id = %invite.identity.server_id,
            invitation_id = %invite.id,
            phase = "probe",
            code,
            "sharing connection could not be verified"
        );
    }
    // A source that already answers needs nothing accepted.
    let acceptance = if request.accept && !connected && !combined.network.is_empty() {
        Some(crate::sharing_network::accept::accept(&state, invite.id, &combined.network).await)
    } else {
        None
    };
    Ok(Json(
        json!({"name":invite.name,"network":combined.network,"connected":connected,"connection_error":connection_error,"diagnosis":diagnosis,"acceptance":acceptance}),
    ))
}
fn legacy_code(outcome: &str) -> &'static str {
    match outcome {
        "identity_mismatch" => "sharing_identity_mismatch",
        "protocol_unsupported" => "sharing_protocol_unsupported",
        "auth_failed" => "sharing_peer_auth_failed",
        "invalid_response" => "sharing_invalid_peer_response",
        _ => "sharing_peer_unavailable",
    }
}
/// Diagnose the saved import's approved endpoints from this serving node.
/// Read-only: it persists nothing and sends no credential.
async fn import_connection(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let import_id = id(&value)?;
    let import = state
        .store
        .sharing_import(import_id)
        .await
        .map_err(authority)?
        .ok_or_else(|| failure(StatusCode::NOT_FOUND, "sharing_not_found"))?;
    let expected = SharingIdentity {
        server_id: import.summary.source_server_id,
        catalogue_epoch: import.summary.catalogue_epoch,
        created_at_ms: 0,
    };
    let diagnosis =
        crate::sharing_diagnosis::diagnose(&state, &import.summary.endpoints, &expected).await;
    crate::sharing_diagnosis::log(&diagnosis, "import", &import_id);
    Ok(Json(
        json!({"import_id":import_id,"node_id":state.node_id,"diagnosis":diagnosis}),
    ))
}

#[cfg(test)]
mod plex_kind_tests {
    use super::*;
    use axum::response::IntoResponse;

    fn summary(kind: plurx_core::sharing::ImportKind) -> plurx_core::sharing::ImportSummary {
        plurx_core::sharing::ImportSummary {
            id: Uuid::new_v4(),
            source_server_id: Uuid::new_v4(),
            catalogue_epoch: Uuid::new_v4(),
            source_name: "Source".into(),
            claim_id: Uuid::new_v4(),
            remote_grant_id: Some(Uuid::new_v4()),
            state: "active".into(),
            assignment_generation: 1,
            lifecycle_generation: 1,
            endpoint_generation: 1,
            observed_endpoint_revision: None,
            endpoints: vec![],
            kind,
        }
    }

    #[test]
    fn cinema_endpoint_and_re_pair_routes_refuse_plex_imports() {
        assert!(cinema_import(&summary(plurx_core::sharing::ImportKind::Cinema)).is_ok());
        let response = cinema_import(&summary(plurx_core::sharing::ImportKind::Plex))
            .expect_err("Plex import has no Cinema endpoints")
            .into_response();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response
                .extensions()
                .get::<super::super::error::ApiErrorCode>()
                .map(|code| code.code()),
            Some("sharing_plex_import")
        );
    }

    async fn call(
        state: &AppState,
        token: &str,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        use tower::ServiceExt;
        let request = axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(match body {
                Some(body) => axum::body::Body::from(body.to_string()),
                None => axum::body::Body::empty(),
            })
            .expect("request");
        let response = super::super::router(state.clone())
            .oneshot(request)
            .await
            .expect("response");
        let status = response.status();
        let code = response
            .extensions()
            .get::<super::super::error::ApiErrorCode>()
            .map(|code| code.code());
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("body");
        let mut value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if let Some(code) = code {
            value["__code"] = json!(code);
        }
        (status, value)
    }

    /// A fake plex.tv answering the resources call with the scrubbed T0
    /// capture; `plain_http` turns every connection into plain HTTP, which
    /// Cinema never dials.
    async fn plex_tv(plain_http: bool) -> String {
        let path = format!(
            "{}/../plurx-plex/tests/fixtures/tv/resources-owned.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let mut body = std::fs::read_to_string(&path).expect("fixture");
        if plain_http {
            body = body.replace("https", "http");
        }
        let app = axum::Router::new().route(
            "/api/v2/resources",
            axum::routing::get(move |h: axum::http::HeaderMap| {
                let body = body.clone();
                async move {
                    if h.get("x-plex-token").is_none_or(|v| v != "account-token") {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    ([("content-type", "application/json")], body).into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn plex_servers_list_the_admins_servers_and_refuse_unusable_imports() {
        const SERVER: &str = "0123456789abcdef0123456789abcdef01234567";
        let mut state = super::super::source_actor_test_state();
        let admin = state
            .store
            .create_user("plex-routes-admin", "fixture-hash", true)
            .await
            .expect("admin");
        let token = "plex-routes-login";
        state
            .store
            .create_token(&plurx_core::auth::hash_token(token), admin.id, None)
            .await
            .expect("login");
        state.plex_accounts = std::sync::Arc::new(crate::plex_account::PlexAccountManager::new(
            state.store.clone(),
            state.sharing.key.clone(),
            plex_tv(false).await,
        ));

        let (status, body) = call(&state, token, "GET", "/api/v1/sharing/plex/servers", None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["__code"], json!("plex_account_not_linked"));

        state
            .store
            .put_plex_account(&plurx_core::domain::PlexAccountLink {
                user_id: admin.id,
                account_uuid: "acct".into(),
                username: "plex-admin".into(),
                token: state
                    .sharing
                    .key
                    .seal_plex(
                        plurx_core::secrets::PlexSecret::Account {
                            user_id: admin.id,
                            account_uuid: "acct",
                        },
                        "account-token",
                    )
                    .expect("seal"),
                linked_at_ms: 1,
                last_checked_at_ms: 0,
                last_error: None,
            })
            .await
            .expect("link");
        let (status, body) = call(&state, token, "GET", "/api/v1/sharing/plex/servers", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let servers = body["servers"].as_array().expect("servers");
        assert_eq!(servers.len(), 1, "players are not servers");
        assert_eq!(servers[0]["client_identifier"], json!(SERVER));
        assert_eq!(servers[0]["owned"], json!(true));
        assert_eq!(servers[0]["connections"], json!(2));
        assert!(servers[0]["import"].is_null());
        // Nothing in the answer is a token.
        assert!(!body.to_string().contains("token"));

        let (status, body) = call(
            &state,
            token,
            "POST",
            "/api/v1/sharing/imports/plex",
            Some(json!({"client_identifier": "not-a-server-of-this-account"})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["__code"], json!("plex_server_not_found"));

        // A server reachable only over plain HTTP is never imported.
        state.plex_accounts = std::sync::Arc::new(crate::plex_account::PlexAccountManager::new(
            state.store.clone(),
            state.sharing.key.clone(),
            plex_tv(true).await,
        ));
        let (status, body) = call(
            &state,
            token,
            "POST",
            "/api/v1/sharing/imports/plex",
            Some(json!({"client_identifier": SERVER})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["__code"], json!("plex_no_usable_connection"));
        assert!(state
            .store
            .plex_imports()
            .await
            .expect("imports")
            .is_empty());
    }

    #[tokio::test]
    async fn shared_plex_libraries_are_assigned_to_any_viewer() {
        let state = super::super::source_actor_test_state();
        let admin = state
            .store
            .create_user("plex-assign-admin", "fixture-hash", true)
            .await
            .expect("admin");
        let viewer = state
            .store
            .create_user("plex-assign-viewer", "fixture-hash", false)
            .await
            .expect("viewer");
        let token = "plex-assign-login";
        state
            .store
            .create_token(&plurx_core::auth::hash_token(token), admin.id, None)
            .await
            .expect("login");
        let id = super::super::plex_import_test_fixture(&state, admin.id).await;
        let record = state
            .store
            .plex_import(id)
            .await
            .expect("record")
            .expect("present");
        assert_eq!(
            state
                .store
                .refresh_plex_import(
                    plurx_core::plex_source::RefreshedPlexImport {
                        id,
                        owner_kind: plurx_core::plex_source::PlexOwnerKind::Shared,
                        connections_json: "[]".into(),
                        token: record.token.clone(),
                        now_ms: 5_000,
                    },
                    None,
                )
                .await
                .expect("refresh"),
            plurx_core::plex_source::PlexImportWrite::Written
        );
        let generation = state
            .store
            .sharing_import(id)
            .await
            .expect("import")
            .expect("present")
            .summary
            .assignment_generation;
        let uri = format!("/api/v1/sharing/imports/{id}/assignments");
        let request = |users: Vec<i64>| {
            json!({
                "expected_assignment_generation": generation,
                "assignments": [{"library_id": "1", "user_ids": users}],
            })
        };
        // Each viewer reads it with their own Plex account (T4c), so it is
        // assigned to anyone, the importing account included.
        let (status, body) = call(
            &state,
            token,
            "PUT",
            &uri,
            Some(request(vec![viewer.id, admin.id])),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    #[tokio::test]
    async fn imports_list_shows_plex_imports_without_a_pairing_code() {
        use tower::ServiceExt;
        let state = super::super::source_actor_test_state();
        let admin = state
            .store
            .create_user("plex-list-admin", "fixture-hash", true)
            .await
            .expect("admin");
        let token = "plex-list-login";
        state
            .store
            .create_token(&plurx_core::auth::hash_token(token), admin.id, None)
            .await
            .expect("login");
        let id = super::super::plex_import_test_fixture(&state, admin.id).await;
        let request = axum::http::Request::builder()
            .uri("/api/v1/sharing/imports")
            .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
            .body(axum::body::Body::empty())
            .expect("request");
        let response = super::super::router(state.clone())
            .oneshot(request)
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("body");
        let value: Value = serde_json::from_slice(&body).expect("json");
        let rows = value["imports"].as_array().expect("imports");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["import"]["id"], json!(id));
        assert_eq!(rows[0]["import"]["kind"], json!("plex"));
        assert_eq!(rows[0]["import"]["endpoints"], json!([]));
        assert!(rows[0]["pairing_code"].is_null());
        // The native apps keep this row read-only only if it has exactly the
        // shape of the fixture's `plex-import` row, which their tests decode.
        let fixture = crate::sharing_protocol_fixture::fixture();
        let case = fixture["import_rows"]["rows"]
            .as_array()
            .expect("import rows")
            .iter()
            .find(|case| case["id"] == "plex-import")
            .expect("plex-import case");
        let keys = |row: &Value| {
            let mut keys: Vec<String> = row.as_object().expect("object").keys().cloned().collect();
            keys.sort();
            keys
        };
        assert_eq!(keys(&rows[0]), keys(&case["row"]));
        assert_eq!(keys(&rows[0]["import"]), keys(&case["row"]["import"]));
        for field in ["kind", "endpoints", "state", "source_name"] {
            assert_eq!(
                rows[0]["import"][field], case["row"]["import"][field],
                "{field}"
            );
        }
    }
}
