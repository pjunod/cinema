//! HTTP boundary for a daemon serving while its prior local jobs remain held.
use axum::extract::{MatchedPath, Request};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::error::ApiError;
use super::{cluster_features, cluster_operations, internal_auth_revocation, internal_clock};

/// Exact Axum route patterns, with their original authentication and deadlines.
/// Allowing a prefix or every GET would admit native producers and cleanup.
fn allowed(method: &Method, path: &str) -> bool {
    if *method == Method::POST {
        // Logout invalidates the bearer and its grants through Store and
        // peer auth; it does not stop a producer or remove media files.
        return matches!(
            path,
            "/api/v1/setup"
                | "/api/v1/auth/login"
                | "/api/v1/auth/logout"
                | internal_auth_revocation::PATH
        );
    }
    if *method != Method::GET && *method != Method::HEAD {
        return false;
    }
    matches!(
        path,
        "/" | "/web"
            | "/web/"
            | "/assets/{*path}"
            | "/assets/cluster-panel.js"
            | "/assets/playback-policy.js"
            | "/assets/playback-control.js"
            | "/assets/live-tv.js"
            | "/assets/library-channels.js"
            | "/assets/reader.js"
            | "/assets/reader.css"
            | "/connect.svg"
            | "/manifest.webmanifest"
            | "/icons/{file}"
            | "/healthz"
            | "/readyz"
            | "/metrics"
            | "/api/v1/server"
            | "/api/v1/server/discovery"
            | "/api/v1/server/node"
            | "/api/v1/me"
            | "/api/v1/features"
            | "/api/v1/libraries"
            | "/api/v1/libraries/{id}/items"
            | "/api/v1/items/{id}"
            | "/api/v1/items/{id}/annotations"
            | "/api/v1/items/{id}/tags"
            | "/api/v1/hubs"
            | "/api/v1/home/previews"
            | "/api/v1/home/rows"
            | "/api/v1/home/layout"
            | "/api/v1/rows"
            | "/api/v1/rows/{id}/items"
            | "/api/v1/tags"
            | "/api/v1/tags/{id}/items"
            | "/api/v1/search"
            | "/api/v1/lists/{list}"
            | "/api/v1/maintenance"
            | "/api/v1/system/logs"
            | "/api/v1/cluster/nodes"
            | "/api/v1/cluster/status"
            | "/api/v1/cluster/ingress"
            | cluster_operations::INTERNAL_PATH
            | cluster_features::INTERNAL_PATH
            | internal_clock::PATH
    )
}

pub(super) async fn guard(request: Request, next: Next) -> Response {
    if request
        .extensions()
        .get::<MatchedPath>()
        .is_some_and(|path| allowed(request.method(), path.as_str()))
    {
        return next.run(request).await;
    }
    let mut response = ApiError::TypedRetry {
        status: StatusCode::SERVICE_UNAVAILABLE,
        code: "local_job_quarantine",
        message: "Cinema can serve its library, but local media work is paused while interrupted jobs are reconciled.".into(),
        retry_after_seconds: 5,
    }
    .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::routing::{get, post};
    use axum::Router;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    #[tokio::test]
    async fn quarantine_allows_catalogue_and_login_and_refuses_media_before_handlers() {
        let api = Router::new()
            .route("/auth/login", post(|| async { "login" }))
            .route(
                "/items/{id}",
                get(|| async { "item" }).patch(|| async { "edit" }),
            )
            .route("/items/{id}/photo", get(|| async { "image work" }))
            .route("/files/{id}/hls/sessions", post(|| async { "producer" }));
        let router = Router::new()
            .nest("/api/v1", api)
            .route("/readyz", get(|| async { "ready" }))
            .fallback(|| async { "unmatched handler" })
            .layer(axum::middleware::from_fn(guard));
        for (method, path, expected) in [
            (Method::POST, "/api/v1/auth/login", StatusCode::OK),
            (Method::GET, "/api/v1/items/4", StatusCode::OK),
            (Method::GET, "/readyz", StatusCode::OK),
            (
                Method::PATCH,
                "/api/v1/items/4",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                Method::GET,
                "/api/v1/items/4/photo",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                Method::POST,
                "/api/v1/files/4/hls/sessions",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (Method::GET, "/unknown", StatusCode::SERVICE_UNAVAILABLE),
        ] {
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .body(Body::empty())
                        .expect("quarantine route request"),
                )
                .await
                .expect("quarantine route response");
            assert_eq!(response.status(), expected, "{path}");
            if expected == StatusCode::SERVICE_UNAVAILABLE {
                assert_eq!(response.headers()[header::RETRY_AFTER], "5");
                let body = response
                    .into_body()
                    .collect()
                    .await
                    .expect("quarantine body");
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&body.to_bytes())
                        .expect("quarantine JSON")["code"],
                    "local_job_quarantine"
                );
            }
        }
    }
}
