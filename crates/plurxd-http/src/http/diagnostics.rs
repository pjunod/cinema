//! HTTP extraction and peer authorization for diagnostic snapshots.
use crate::{
    diagnostics::{self, SnapshotDeps, PEER_PATH},
    http::extract::{AdminUser, AuthUser},
    state::AppState,
};
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::{header, HeaderMap, Method, StatusCode},
    response::Response,
    routing::{get, post},
    Router,
};

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .without_v07_checks()
        .route("/api/v1/diagnostics/capabilities", get(capabilities))
        .route("/api/v1/diagnostics/history", post(history))
        .route("/api/v1/diagnostics/snapshots", post(create))
        .route(
            "/api/v1/diagnostics/snapshots/{id}",
            get(read).delete(erase),
        )
        .route(PEER_PATH, post(peer))
        .layer(DefaultBodyLimit::max(16 * 1024))
}
pub(crate) fn eligible(method: &Method, path: &str) -> bool {
    (method == Method::POST && path == "/api/v1/diagnostics/history")
        || (method == Method::GET && path == "/api/v1/diagnostics/capabilities")
        || (path == "/api/v1/diagnostics/snapshots" && method == Method::POST)
        || (path.starts_with("/api/v1/diagnostics/snapshots/")
            && (method == Method::GET || method == Method::DELETE))
        || (path == PEER_PATH && method == Method::POST)
}

pub(crate) async fn history(
    AdminUser(user): AdminUser,
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Response, StatusCode> {
    diagnostics::incident_history(&user, state.store.as_ref(), body).await
}

pub(crate) async fn capabilities(State(state): State<AppState>) -> Response {
    diagnostics::snapshot_capabilities(crate::telemetry::diagnostics(state.store.clone()))
}

pub(crate) async fn create(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Response, StatusCode> {
    diagnostics::create_snapshot(
        user,
        SnapshotDeps {
            store: state.store.clone(),
            cluster: state.cluster.clone(),
            node_id: state.node_id.clone(),
            shutdown: state.shutdown.clone(),
            transcode: state.transcode.clone(),
            app_version: crate::version::SEMVER,
            build: crate::version::BUILD,
        },
        body,
    )
}

pub(crate) async fn read(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, StatusCode> {
    diagnostics::read_snapshot(user, crate::telemetry::diagnostics(state.store.clone()), id)
}

pub(crate) async fn erase(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, StatusCode> {
    diagnostics::erase_snapshot(user, crate::telemetry::diagnostics(state.store.clone()), id)
}

pub(crate) async fn peer(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    crate::http::internal_media::authorize(&state, &headers, "POST", PEER_PATH, &body).await?;
    let bytes = diagnostics::peer_snapshot(state.store.clone(), body).await?;
    let auth = plurxd_cluster::cluster::calls::exact_auth_from_headers(&headers)
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let payload = plurxd_cluster::cluster::calls::signed_response_payload(200, &bytes);
    let signature = state
        .cluster
        .authentication()
        .sign_exact_response(&auth.node_id, &auth.nonce, PEER_PATH, &payload)
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let mut response = diagnostics::private(bytes);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/json"),
    );
    response.headers_mut().insert(
        plurxd_cluster::cluster::calls::RESPONSE_SIGNATURE_HEADER,
        axum::http::HeaderValue::from_str(&signature)
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
    );
    Ok(response)
}
