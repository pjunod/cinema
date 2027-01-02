//! One projection outside the peer guard, including admission and timeout
//! failures before a Source handler runs. Success bodies keep their custody.
use super::*;
use crate::http::error::ApiErrorCode;
use crate::sharing_client::persistence::{Answer, Terminal, HEADER};

pub(in crate::http) fn affirmed(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(HEADER).iter();
    values.next().is_some_and(|v| v == "v1") && values.next().is_none()
}

pub(super) fn negotiated(request: &Request<Body>) -> bool {
    affirmed(request.headers())
        && request
            .extensions()
            .get::<axum::extract::MatchedPath>()
            .and_then(|path| {
                path.as_str()
                    .strip_prefix("/sharing/v1/items/{item}/files/{file}/sessions/{request}/")
            })
            .is_some_and(|op| {
                matches!(
                    op,
                    "status" | "control" | "vod-status" | "resources" | "direct"
                )
            })
}

fn terminal(code: Terminal) -> Response {
    (StatusCode::GONE, Json(Answer::Terminal { code })).into_response()
}

#[derive(Clone, Copy)]
pub(in crate::http) struct UnresolvedStatus;

pub(in crate::http) async fn project(response: Response) -> Response {
    let response = if response.extensions().get::<UnresolvedStatus>().is_some() {
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    } else {
        response
    };
    let status = response.status();
    if let Some(code) = response.extensions().get::<Terminal>() {
        return terminal(*code);
    }

    // The direct range protocol has a verified 416 head and no body.
    if status.is_success()
        || (status == StatusCode::RANGE_NOT_SATISFIABLE
            && response.headers().contains_key(header::CONTENT_RANGE))
    {
        return response;
    }
    let seconds = response
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|h| h.to_str().ok()?.parse::<u32>().ok())
        .unwrap_or(1)
        .clamp(1, 10);
    // A cluster stream relay can retain the original error body without
    // its local ApiErrorCode extension. Never read a successful media body.
    let code = match response.extensions().get::<ApiErrorCode>() {
        Some(code) => code.code().to_owned(),
        None => {
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap_or_default();
            serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|v| v.get("code")?.as_str().map(str::to_owned))
                .unwrap_or_default()
        }
    };
    let code = match (status, code.as_str()) {
        (StatusCode::NOT_FOUND, "sharing_not_found")
        | (StatusCode::SERVICE_UNAVAILABLE, "sharing_disabled") => {
            return terminal(Terminal::Revoked)
        }
        (StatusCode::GONE, "session_ended") => return terminal(Terminal::Ended),
        (StatusCode::GONE, "source_changed") => return terminal(Terminal::TitleRemoved),
        // Persistence describes the session. Keep the permanent object
        // refusal so the Receiver can answer this request with its own 422.
        (StatusCode::UNPROCESSABLE_ENTITY, "sharing_start_unsupported") => {
            "sharing_start_unsupported"
        }
        (_, "segment_pending") => "segment_pending",
        (_, "sharing_resource_busy") => "sharing_resource_busy",
        _ => crate::sharing_client::SOURCE_LIVE_RETRY_CODE,
    };
    let status = if status == StatusCode::TOO_MANY_REQUESTS {
        status
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        status,
        [(header::RETRY_AFTER, seconds.to_string())],
        Json(Answer::Transient {
            code: code.into(),
            retry_after_ms: seconds * 1000,
        }),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;

    #[tokio::test]
    async fn shared_guard_negotiates_only_live_routes() {
        let mut router = Router::new();
        for operation in [
            "status",
            "vod-status",
            "resources",
            "control",
            "direct",
            "end",
        ] {
            let path = format!(
                "/sharing/v1/items/{{item}}/files/{{file}}/sessions/{{request}}/{operation}"
            );
            router = router.route(
                &path,
                post(|request: Request<Body>| async move {
                    let error = failure(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "sharing_authority_unavailable",
                    )
                    .into_response();
                    if negotiated(&request) {
                        project(error).await
                    } else {
                        error
                    }
                }),
            );
        }
        for operation in [
            "status",
            "vod-status",
            "resources",
            "control",
            "direct",
            "end",
        ] {
            for affirmation in [None, Some("v1"), Some("v2")] {
                let mut request = Request::post(format!(
                    "/sharing/v1/items/a/files/b/sessions/c/{operation}"
                ));
                if let Some(value) = affirmation {
                    request = request.header(HEADER, value);
                }
                let response = router
                    .clone()
                    .oneshot(request.body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                let enabled = affirmation == Some("v1") && operation != "end";
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                assert_eq!(
                    response.headers().contains_key(header::RETRY_AFTER),
                    enabled
                );
                let body: Value =
                    serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap())
                        .unwrap();
                assert_eq!(body.get("persistence").is_some(), enabled);
            }
        }
    }

    #[tokio::test]
    async fn shared_guard_disabled_is_revoked_but_store_failure_retries() {
        for (code, status, persistence, reason) in [
            ("sharing_disabled", StatusCode::GONE, "terminal", "revoked"),
            (
                "sharing_authority_unavailable",
                StatusCode::SERVICE_UNAVAILABLE,
                "transient",
                crate::sharing_client::SOURCE_LIVE_RETRY_CODE,
            ),
        ] {
            let original = failure(StatusCode::SERVICE_UNAVAILABLE, code).into_response();
            assert_eq!(original.status(), StatusCode::SERVICE_UNAVAILABLE);
            let response = project(original).await;
            assert_eq!(response.status(), status);
            let body: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap())
                    .unwrap();
            assert_eq!(body["persistence"], persistence);
            assert_eq!(body["code"], reason);
        }
    }

    #[tokio::test]
    async fn shared_guard_projects_bare_failures_and_revocation() {
        for status in [
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::BAD_GATEWAY,
            StatusCode::GATEWAY_TIMEOUT,
            StatusCode::TOO_MANY_REQUESTS,
        ] {
            let response = project(status.into_response()).await;
            assert!(matches!(
                response.status(),
                StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS
            ));
            assert_eq!(response.headers()[header::RETRY_AFTER], "1");
            let body: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap())
                    .unwrap();
            assert_eq!(body["persistence"], "transient");
            assert_eq!(body["retry_after_ms"], 1000);
        }
        let response =
            project(failure(StatusCode::NOT_FOUND, "sharing_not_found").into_response()).await;
        assert_eq!(response.status(), StatusCode::GONE);
        assert!(!response.headers().contains_key(header::RETRY_AFTER));
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(body, json!({"code":"revoked","persistence":"terminal"}));
    }
}
