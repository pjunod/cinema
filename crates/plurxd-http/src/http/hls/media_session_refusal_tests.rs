// HTTP response and placement regression mounted by the daemon test target.

use crate::cluster::calls::PeerTransportError;
use crate::media_sessions::RemoteStartFailure;

/// D3b, review S3: an owner whose plan differs at Authority answers the 409 a
/// changed source always had, with a body naming the planning refusal; the
/// ingress reads exactly that body as `PlanChanged`. A bare 409 (an older
/// worker, a reused request id) and any other code stay a transport failure.
#[tokio::test]
async fn an_owner_plan_refusal_crosses_to_the_ingress_as_plan_changed() {
    use axum::response::IntoResponse;
    let worker =
        crate::http::internal_media_sessions::RemoteStartError::PlanChanged.into_response();
    assert_eq!(worker.status(), axum::http::StatusCode::CONFLICT);
    let body = axum::body::to_bytes(worker.into_body(), 4096)
        .await
        .expect("worker body");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).expect("a JSON body"),
        serde_json::json!({"code": "catalog_input_unavailable"})
    );
    assert!(crate::http::hls::start_plan::ends_placement(
        &RemoteStartFailure::PlanChanged
    ));
    for failure in [
        RemoteStartFailure::Unavailable,
        RemoteStartFailure::Terminal("transcode_height_unavailable"),
        RemoteStartFailure::Transport(PeerTransportError::InvalidResponse),
    ] {
        assert!(!crate::http::hls::start_plan::ends_placement(&failure));
    }
}

/// D2 item 2, remote arm: a worker's terminal capacity refusal reaches the
/// ingress as its code, so the viewer is not told to wait for a start that no
/// retry can make; every other 503 — an older worker's bodiless one, a fence,
/// a waitable refusal — stays the waitable answer.
#[tokio::test]
async fn a_worker_terminal_capacity_refusal_crosses_to_the_ingress_by_code() {
    use axum::response::IntoResponse;
    use plurxd_media_core::media_sessions::test_support::remote_start_refusal;
    let worker = crate::http::internal_media_sessions::RemoteStartError::TerminalCapacity(
        crate::transcode::TRANSCODE_HEIGHT_UNAVAILABLE,
    )
    .into_response();
    assert_eq!(worker.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
    let body = axum::body::to_bytes(worker.into_body(), 4096)
        .await
        .expect("worker body");
    assert_eq!(
        remote_start_refusal(&body),
        RemoteStartFailure::Terminal(crate::transcode::TRANSCODE_HEIGHT_UNAVAILABLE)
    );
    for waitable in [
        &b""[..],
        crate::serving_fence::SERVING_FENCED_JSON.as_bytes(),
        br#"{"code":"transcode_capacity_pending"}"#,
        br#"{"code":"not_a_contract_code"}"#,
    ] {
        assert_eq!(
            remote_start_refusal(waitable),
            RemoteStartFailure::Unavailable,
            "{}",
            String::from_utf8_lossy(waitable)
        );
    }
}
