//! Authenticated diagnostics grant and enrollment routes.
use super::extract::AuthUser;
use crate::{diagnostics_delivery as delivery, state::AppState};
use axum::{
    body::Bytes,
    extract::State,
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};

fn private(value: impl IntoResponse) -> Response {
    let mut r = value.into_response();
    r.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("private, no-store"),
    );
    r
}
pub(super) fn router() -> Router<AppState> {
    Router::new()
        // Preserve the outer router's literal Plex `:` routes when merged.
        .without_v07_checks()
        .route("/api/v1/diagnostics/upload-grants", post(grant))
        .route(
            "/api/v1/diagnostics/enrollments",
            post(enroll).delete(revoke),
        )
}
pub(super) fn eligible(method: &Method, path: &str) -> bool {
    method == Method::POST && path == "/api/v1/diagnostics/upload-grants"
        || (method == Method::POST || method == Method::DELETE)
            && path == "/api/v1/diagnostics/enrollments"
}
async fn grant(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Response, StatusCode> {
    let value = delivery::grant(&state.store, &body).await?;
    Ok(private(Json(value)))
}

async fn enroll(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Response, StatusCode> {
    let value = delivery::installation(&state.store, &user, &body, reqwest::Method::POST).await?;
    Ok(private(Json(value)))
}

async fn revoke(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Response, StatusCode> {
    let value = delivery::installation(&state.store, &user, &body, reqwest::Method::DELETE).await?;
    Ok(private(Json(value)))
}
