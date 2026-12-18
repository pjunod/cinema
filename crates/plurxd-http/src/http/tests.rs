use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use plurx_core::store::SqliteStore;
use serde_json::{json, Value};
use tower::ServiceExt;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::*;

mod activity_routes;
mod delegation;
mod playback_devices;
mod playback_handoffs;
mod public_copy_wire;
mod resource_capacity;
mod storage_domains;
mod subtitle_generation;

async fn slow_test_handler() -> &'static str {
    tokio::time::sleep(Duration::from_millis(40)).await;
    "ok"
}

#[tokio::test]
async fn clock_route_refuses_household_and_forged_proofs_without_timing() {
    let (app, _) = test_app_with_state();
    for bearer in [None, Some("household-session")] {
        let mut request = Request::builder().uri(internal_clock::PATH);
        if let Some(bearer) = bearer {
            request = request.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::empty()).expect("clock request"))
            .await
            .expect("clock route");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(!response
            .headers()
            .contains_key(peer_transport::RESPONSE_SIGNATURE_HEADER));
        let body = response
            .into_body()
            .collect()
            .await
            .expect("refusal body")
            .to_bytes();
        assert!(!String::from_utf8_lossy(&body).contains("received_unix_ms"));
    }
    let request = Request::builder()
        .uri(internal_clock::PATH)
        .header(peer_transport::NODE_HEADER, "peer")
        .header(peer_transport::TARGET_HEADER, "test-node")
        .header(peer_transport::TIMESTAMP_HEADER, "1")
        .header(
            peer_transport::NONCE_HEADER,
            "123e4567-e89b-42d3-a456-426614174000",
        )
        .header(peer_transport::SIGNATURE_HEADER, "a".repeat(128))
        .body(Body::empty())
        .expect("forged clock request");
    let response = app.oneshot(request).await.expect("forged clock route");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(!response
        .headers()
        .contains_key(peer_transport::RESPONSE_SIGNATURE_HEADER));
}

async fn watch_write_handler(
    axum::extract::Path(case): axum::extract::Path<String>,
) -> &'static str {
    let writes: &[Option<u64>] = match case.as_str() {
        "two" => &[Some(41), Some(45)],
        "unprovable" => &[Some(41), None],
        _ => &[],
    };
    for write in writes {
        plurx_core::store::validation_record_http_watch_write(*write);
    }
    "ok"
}

async fn recorded_store_handler() -> &'static str {
    for class in 0..3 {
        plurx_core::store::validation_time_http_store_operation(class).await;
    }
    "ok"
}

// -- Plex façade census (C-07 M0) ---------------------------------------

fn plex_cell(exposition: &str, handler: &str, outcome: &str) -> u64 {
    let prefix =
        format!("plurx_plex_requests_total{{handler=\"{handler}\",outcome=\"{outcome}\"}} ");
    exposition
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .expect("a fixed census cell")
        .parse()
        .expect("counter")
}

/// The census is only worth reading if its handler list covers every route
/// the façade actually registers. This reads the registrations out of
/// `router()`'s own source rather than a list somebody kept in step by
/// hand, so adding a façade route without a label fails here.
#[test]
fn every_registered_facade_route_has_a_census_label() {
    let source = include_str!("mod.rs");
    let block = source
        .split_once("    let plex_short = Router::new()")
        .expect("plex_short")
        .1
        .split_once("    let plex_routes = Router::new()")
        .expect("plex_routes")
        .0;
    let templates = block
        .match_indices(".route(\"")
        .map(|(index, _)| {
            let rest = &block[index + ".route(\"".len()..];
            rest.split_once('"').expect("template").0
        })
        .collect::<Vec<_>>();
    assert_eq!(
        templates.len(),
        14,
        "the façade registers {} routes: {templates:?}",
        templates.len()
    );
    for template in &templates {
        assert!(
            plex_handler_index(template).is_some(),
            "registered façade route has no census label: {template}"
        );
    }
    // `/search` and `/hubs/search` are one handler and share one label, so
    // fourteen routes map onto thirteen names; `root` is the fourteenth
    // name and is recorded by `root_dispatch` instead of by a route.
    let mut labelled = templates
        .iter()
        .filter_map(|template| plex_handler_index(template))
        .collect::<Vec<_>>();
    labelled.sort_unstable();
    labelled.dedup();
    assert_eq!(labelled.len(), 13);
    assert!(!labelled.contains(&PLEX_ROOT_HANDLER));
    assert_eq!(PLEX_HANDLERS[PLEX_ROOT_HANDLER], "root");
}

#[test]
fn the_census_label_space_is_closed() {
    let exposition = PlexCensus::default().prometheus();
    assert_eq!(
        exposition
            .lines()
            .filter(|line| line.starts_with("plurx_plex_requests_total{"))
            .count(),
        PLEX_HANDLERS.len() * PLEX_OUTCOMES.len()
    );
    // Nothing outside the façade's own templates can reach a label.
    assert!(plex_handler_index("/api/v1/libraries").is_none());
    assert!(plex_handler_index("/library/sections/1/all").is_none());
    assert_eq!(plex_outcome_index(StatusCode::OK), 0);
    assert_eq!(plex_outcome_index(StatusCode::NOT_FOUND), 1);
    assert_eq!(plex_outcome_index(StatusCode::UNAUTHORIZED), 2);
    assert_eq!(plex_outcome_index(StatusCode::FORBIDDEN), 2);
    assert_eq!(plex_outcome_index(StatusCode::INTERNAL_SERVER_ERROR), 3);
    assert_eq!(plex_outcome_index(StatusCode::SERVICE_UNAVAILABLE), 3);
}

#[tokio::test]
async fn an_unauthenticated_facade_request_is_counted_as_a_client_that_tried() {
    let (app, state) = test_app_with_state();
    let before = state.plex_census.prometheus();
    let response = app
        .oneshot(get("/library/sections", None))
        .await
        .expect("response");
    // No `X-Plex-Token`: the façade refuses, and that refusal is the signal
    // a census exists to see.
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let after = state.plex_census.prometheus();
    assert_eq!(
        plex_cell(&after, "sections", "unauthorized"),
        plex_cell(&before, "sections", "unauthorized") + 1
    );
    assert_eq!(
        plex_cell(&after, "sections", "ok"),
        plex_cell(&before, "sections", "ok")
    );
}

#[tokio::test]
async fn the_public_facade_routes_are_counted_and_the_web_app_is_not() {
    let (app, state) = test_app_with_state();
    let root_total = |text: &str| {
        PLEX_OUTCOMES
            .iter()
            .map(|outcome| plex_cell(text, "root", outcome))
            .sum::<u64>()
    };
    let before = state.plex_census.prometheus();

    // `/identity` takes no token and is how a Plex client finds a server.
    let identity = app
        .clone()
        .oneshot(get("/identity", None))
        .await
        .expect("response");
    assert_eq!(identity.status(), StatusCode::OK);
    let after_identity = state.plex_census.prometheus();
    assert_eq!(
        plex_cell(&after_identity, "identity", "ok"),
        plex_cell(&before, "identity", "ok") + 1
    );

    // `/` from a browser is the web app. `root_dispatch` serves both from
    // one handler, so the two branches are asserted one at a time: a total
    // alone cannot tell "the Plex branch counted" from "the web branch
    // counted instead".
    let web_root = app.clone().oneshot(get("/", None)).await.expect("response");
    assert!(web_root.status().is_success());
    let after_web = state.plex_census.prometheus();
    assert_eq!(
        root_total(&after_web),
        root_total(&after_identity),
        "a browser page load is not façade traffic"
    );

    // `/` with Plex headers is the capabilities container.
    let plex_root = app
        .oneshot(
            Request::builder()
                .uri("/")
                .header("x-plex-product", "PlexKodiConnect")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert!(plex_root.status().is_success() || plex_root.status().is_client_error());
    assert_eq!(
        root_total(&state.plex_census.prometheus()),
        root_total(&after_web) + 1,
        "the Plex branch of root_dispatch is the one that counts"
    );
}

#[tokio::test]
async fn a_native_request_never_reaches_the_census() {
    let (app, state) = test_app_with_state();
    let before = state.plex_census.prometheus();
    for path in ["/api/v1/libraries", "/api/v1/search", "/healthz"] {
        let _ = app
            .clone()
            .oneshot(get(path, None))
            .await
            .expect("response");
    }
    assert_eq!(
        state.plex_census.prometheus(),
        before,
        "a native request moved a façade counter"
    );
}

/// The census tests above assert exact deltas, which is only sound if the
/// counter they read is moved by nothing but their own requests. With a
/// process-global counter every other test in this binary that sends
/// façade traffic (`plex_facade_requires_a_valid_token`,
/// `plex_facade_serves_seeded_content`, ...) moves it too, on libtest's
/// parallel threads. This pins the property deterministically instead of
/// by racing: a second router's façade traffic must not reach this one's
/// census, and `/metrics` must render this router's census, not another.
#[tokio::test]
async fn each_router_counts_only_its_own_facade_requests() {
    let (app, state) = test_app_with_state();
    let (other_app, _other_state) = test_app_with_state();
    let before = state.plex_census.prometheus();
    for _ in 0..3 {
        let _ = other_app
            .clone()
            .oneshot(get("/library/sections", None))
            .await
            .expect("response");
    }
    assert_eq!(
        state.plex_census.prometheus(),
        before,
        "another router's façade request moved this router's census"
    );

    let _ = app
        .clone()
        .oneshot(get("/library/sections", None))
        .await
        .expect("response");
    let metrics = app.oneshot(get("/metrics", None)).await.expect("response");
    let body = axum::body::to_bytes(metrics.into_body(), usize::MAX)
        .await
        .expect("body");
    let exposition = String::from_utf8(body.to_vec()).expect("utf-8");
    assert_eq!(
        plex_cell(&exposition, "sections", "unauthorized"),
        plex_cell(&before, "sections", "unauthorized") + 1,
        "/metrics renders the census of the router that served it"
    );
}

/// C-07 M5 (PLEX-FACADE-PAGING §5.4 acceptance): `/metrics` carries the
/// four route-cache families, rendered from the coordinator serving this
/// router, so the counts are exactly this test's lookups. The test app is
/// SQLite, where the applied view is the store itself and hands out no
/// stamp (E1c, §4.2 "Standalone"): the first lookup is one local view read,
/// held for one lease as before E1c, and the second is answered by it.
#[tokio::test]
async fn metrics_render_the_media_session_route_cache_families() {
    let (app, state) = test_app_with_state();
    let session_id = "00000000-0000-4000-8000-0000000000e1";
    assert!(state
        .media_sessions
        .route(session_id)
        .await
        .expect("miss")
        .is_none());
    assert!(state
        .media_sessions
        .route(session_id)
        .await
        .expect("held miss")
        .is_none());
    let metrics = app.oneshot(get("/metrics", None)).await.expect("response");
    assert_eq!(metrics.status(), StatusCode::OK);
    let body = axum::body::to_bytes(metrics.into_body(), usize::MAX)
        .await
        .expect("body");
    let exposition = String::from_utf8(body.to_vec()).expect("utf-8");
    for line in [
        "# TYPE plurx_media_session_route_lookups_total counter\n",
        "# TYPE plurx_media_session_route_lock_seconds histogram\n",
        "# TYPE plurx_media_session_route_prune_entries histogram\n",
        "# TYPE plurx_media_session_route_cache_entries gauge\n",
        "plurx_media_session_route_lookups_total{result=\"view\"} 1\n",
        "plurx_media_session_route_lookups_total{result=\"store\"} 0\n",
        "plurx_media_session_route_lookups_total{result=\"observed\"} 1\n",
        "plurx_media_session_route_lookups_total{result=\"cache_hit\"} 0\n",
        "plurx_media_session_route_lookups_total{result=\"single_flight_hit\"} 0\n",
    ] {
        assert!(exposition.contains(line), "/metrics is missing {line:?}");
    }
}

// -- observability baseline (C-08 M1/M2/M3) -----------------------------

use crate::logbuf::testwriter::CapturedWriter;

async fn streaming_test_handler() -> Response {
    // Three frames, 100 ms apart: the response head is available at once
    // and the body takes a third of a second, which is the whole point of
    // measuring the two separately.
    let frames = futures_util::stream::unfold(0_u8, |index| async move {
        if index >= 3 {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        Some((
            Ok::<_, std::io::Error>(bytes::Bytes::from_static(b"frame")),
            index + 1,
        ))
    });
    axum::body::Body::from_stream(frames).into_response()
}

/// The two observability layers over three routes with known shapes, in the
/// same order `router()` adds them.
///
/// The metrics layer records into a table this test owns rather than the
/// process-wide one, so its counts are exact: every other router test in
/// this binary increments the process-wide cells in parallel, and two of
/// these tests share the `search` group.
fn observability_probe_router() -> (Router, &'static HttpRequestMetrics) {
    let metrics: &'static HttpRequestMetrics = Box::leak(Box::default());
    let access_lines: &'static AccessLineThrottle = Box::leak(Box::default());
    let router = Router::new()
        .route("/api/v1/items/{id}", axum::routing::get(|| async { "ok" }))
        .route(
            "/api/v1/settings",
            axum::routing::get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom") }),
        )
        .route(
            "/api/v1/cluster/status",
            axum::routing::get(|| async { (StatusCode::SERVICE_UNAVAILABLE, "refused") }),
        )
        .route("/api/v1/search", axum::routing::get(streaming_test_handler))
        .layer(axum::middleware::from_fn(
            move |request: Request<axum::body::Body>, next: Next| {
                measure_http_request(metrics, access_lines, request, next)
            },
        ))
        .layer(axum::middleware::from_fn(http_request_id));
    (router, metrics)
}

fn request_cell(exposition: &str, group: &str, method: &str, status: &str) -> u64 {
    let prefix = format!(
            "plurx_http_requests_total{{route_group=\"{group}\",method=\"{method}\",status=\"{status}\"}} "
        );
    exposition
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .expect("a fixed request cell")
        .parse()
        .expect("counter")
}

fn body_cell(exposition: &str, group: &str, outcome: &str) -> u64 {
    let prefix =
        format!("plurx_http_bodies_total{{route_group=\"{group}\",outcome=\"{outcome}\"}} ");
    exposition
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .expect("a fixed body cell")
        .parse()
        .expect("counter")
}

fn body_seconds_sum(exposition: &str, group: &str) -> f64 {
    let prefix = format!("plurx_http_body_seconds_sum{{route_group=\"{group}\"}} ");
    exposition
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .expect("a fixed body sum")
        .parse()
        .expect("seconds")
}

#[tokio::test]
async fn a_request_is_labelled_by_its_route_group_and_never_by_its_uri() {
    let (app, metrics) = observability_probe_router();
    let before = metrics.render();
    let response = app
        .oneshot(get("/api/v1/items/424242", None))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let after = metrics.render();
    assert_eq!(
        request_cell(&after, "item", "get", "2xx"),
        request_cell(&before, "item", "get", "2xx") + 1
    );
    // The concrete id reached the template but must not have reached a
    // label. `424242` is distinctive enough that a stray substring match
    // would be a real leak rather than a coincidence.
    assert!(
        !after.contains("424242"),
        "a request id reached the exposition"
    );
}

#[tokio::test]
async fn an_unmatched_path_uses_one_shared_label_and_mints_no_series() {
    let (app, metrics) = observability_probe_router();
    let before = metrics.render();
    let before_lines = before
        .lines()
        .filter(|line| line.starts_with("plurx_http_requests_total{"))
        .count();
    for index in 0..100 {
        let response = app
            .clone()
            .oneshot(get(&format!("/nothing/here/{index}"), None))
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    let after = metrics.render();
    assert!(
        request_cell(&after, "other", "get", "4xx")
            >= request_cell(&before, "other", "get", "4xx") + 100
    );
    assert_eq!(
        after
            .lines()
            .filter(|line| line.starts_with("plurx_http_requests_total{"))
            .count(),
        before_lines,
        "a hundred distinct paths must not mint a single new series"
    );
}

#[test]
fn the_request_label_space_is_closed() {
    let exposition = prometheus_http_request_metrics();
    assert_eq!(
        exposition
            .lines()
            .filter(|line| line.starts_with("plurx_http_requests_total{"))
            .count(),
        HTTP_ROUTE_GROUPS.len() * HTTP_METHODS.len() * HTTP_STATUS_CLASSES.len()
    );
    assert_eq!(
        exposition
            .lines()
            .filter(|line| line.starts_with("plurx_http_bodies_total{"))
            .count(),
        HTTP_ROUTE_GROUPS.len() * HTTP_BODY_OUTCOMES.len()
    );
    // Every label value in the exposition comes from one of the three
    // fixed arrays, so the arrays are the whole vocabulary.
    for line in exposition
        .lines()
        .filter(|line| line.starts_with("plurx_http_requests_total{"))
    {
        let labels = line
            .split_once('{')
            .expect("labels")
            .1
            .split_once('}')
            .expect("labels")
            .0;
        let values = labels
            .split(',')
            .map(|pair| pair.split_once('=').expect("pair").1.trim_matches('"'))
            .collect::<Vec<_>>();
        assert!(HTTP_ROUTE_GROUPS.contains(&values[0]), "{line}");
        assert!(HTTP_METHODS.contains(&values[1]), "{line}");
        assert!(HTTP_STATUS_CLASSES.contains(&values[2]), "{line}");
    }
    assert_eq!(http_method_index(&Method::TRACE), 6);
    assert_eq!(http_status_class_index(StatusCode::CONTINUE), 4);
}

#[tokio::test]
async fn header_latency_and_body_delivery_are_separate_measurements() {
    let (app, metrics) = observability_probe_router();
    let before = metrics.render();
    let started_at = Instant::now();
    let response = app
        .oneshot(get("/api/v1/search", None))
        .await
        .expect("response");
    // `oneshot` resolves when the handler has returned its response; the
    // body has not been read yet.
    let to_headers = started_at.elapsed();
    let drained = Instant::now();
    let body = response.into_body().collect().await.expect("body");
    let to_last_frame = drained.elapsed();
    assert_eq!(body.to_bytes().len(), 15);
    assert!(
        to_headers < Duration::from_millis(80),
        "the response head took {to_headers:?}"
    );
    assert!(
        to_last_frame >= Duration::from_millis(250),
        "the body took {to_last_frame:?}"
    );
    let after = metrics.render();
    assert_eq!(
        body_cell(&after, "search", "complete"),
        body_cell(&before, "search", "complete") + 1
    );
    // The body histogram describes delivery, not the handler: it must have
    // grown by roughly the streaming time, which is an order of magnitude
    // more than the response head took.
    let delivered = body_seconds_sum(&after, "search") - body_seconds_sum(&before, "search");
    assert!(delivered >= 0.25, "body seconds grew by {delivered}");
}

#[tokio::test]
async fn an_abandoned_body_counts_aborted_and_not_as_an_error() {
    let (app, metrics) = observability_probe_router();
    let before = metrics.render();
    let response = app
        .oneshot(get("/api/v1/search", None))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    // The consumer goes away without reading a frame, exactly as a client
    // that seeks away from a segment does.
    drop(response);
    let after = metrics.render();
    assert_eq!(
        body_cell(&after, "search", "aborted"),
        body_cell(&before, "search", "aborted") + 1
    );
    assert_eq!(
        body_cell(&after, "search", "complete"),
        body_cell(&before, "search", "complete"),
        "an abandoned body is not a completed one"
    );
    assert_eq!(
        request_cell(&after, "search", "get", "2xx"),
        request_cell(&before, "search", "get", "2xx") + 1,
        "and the request itself still succeeded"
    );
}

/// Four 5-byte frames from a stream, so the body cannot know it has ended
/// until it is polled past its last frame — the shape of every direct play
/// range and HLS segment plurx serves.
fn four_frame_stream_body() -> axum::body::Body {
    axum::body::Body::from_stream(futures_util::stream::iter(
        (0..4).map(|_| Ok::<_, std::io::Error>(bytes::Bytes::from_static(b"frame"))),
    ))
}

/// `/api/v1/items/length` declares `Content-Length: 20` for the stream the
/// way `stream.rs` and `hls.rs` do; any other id leaves hyper to frame it
/// chunked.
async fn framed_stream_handler(
    axum::extract::Path(framing): axum::extract::Path<String>,
) -> Response {
    let mut response = four_frame_stream_body().into_response();
    if framing == "length" {
        response
            .headers_mut()
            .insert(header::CONTENT_LENGTH, HeaderValue::from_static("20"));
    }
    response
}

/// One request on a fresh HTTP/1.1 connection, read until the server
/// closes it. `connection: close` makes that close the end of the
/// exchange, and hyper closes only after its dispatcher has let go of the
/// body, so the body's outcome is recorded by the time this returns.
async fn raw_http1_exchange(address: std::net::SocketAddr, method: &str, path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut stream = tokio::net::TcpStream::connect(address)
        .await
        .expect("connect");
    stream
        .write_all(
            format!("{method} {path} HTTP/1.1\r\nhost: plurx.test\r\nconnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .expect("request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("response");
    String::from_utf8(raw).expect("a UTF-8 response")
}

/// The #461 review's reproduction, kept as the regression test: through a
/// real hyper connection rather than `oneshot` + `collect()`, which always
/// polls a body to its end and so can never see how hyper lets go of a
/// fixed-length one.
#[tokio::test]
async fn a_fully_delivered_body_counts_complete_over_a_real_connection_whatever_its_framing() {
    let metrics: &'static HttpRequestMetrics = Box::leak(Box::default());
    let access_lines: &'static AccessLineThrottle = Box::leak(Box::default());
    let app = Router::new()
        .route(
            "/api/v1/items/{id}",
            axum::routing::get(framed_stream_handler),
        )
        .layer(axum::middleware::from_fn(
            move |request: Request<axum::body::Body>, next: Next| {
                measure_http_request(metrics, access_lines, request, next)
            },
        ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("address");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let chunked = raw_http1_exchange(address, "GET", "/api/v1/items/chunked").await;
    let length = raw_http1_exchange(address, "GET", "/api/v1/items/length").await;
    assert!(
        chunked
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked"),
        "{chunked}"
    );
    assert!(
        length.to_ascii_lowercase().contains("content-length: 20"),
        "{length}"
    );
    for response in [&chunked, &length] {
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert_eq!(response.matches("frame").count(), 4, "{response}");
    }
    let exposition = metrics.render();
    assert_eq!(
        (
            body_cell(&exposition, "item", "complete"),
            body_cell(&exposition, "item", "aborted")
        ),
        (2, 0),
        "both bodies reached the client whole, so neither was abandoned"
    );

    // HEAD: axum answers it from the GET route with the GET's headers, and
    // hyper writes no body. Nothing was promised, so nothing was abandoned.
    let head = raw_http1_exchange(address, "HEAD", "/api/v1/items/length").await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(!head.contains("frame"), "{head}");
    let exposition = metrics.render();
    assert_eq!(
        (
            body_cell(&exposition, "item", "complete"),
            body_cell(&exposition, "item", "aborted")
        ),
        (3, 0),
        "a HEAD response has no body to abandon"
    );
}

/// The other half of the byte count: a fixed-length body let go of before
/// it yielded its declared length is still a consumer that went away, and
/// one that yielded all of it is complete without ever being polled to
/// `None` — which is exactly what hyper does with it.
#[tokio::test]
async fn a_fixed_length_body_is_complete_at_its_declared_length_and_aborted_short_of_it() {
    let metrics: &'static HttpRequestMetrics = Box::leak(Box::default());
    let group = http_route_group("/api/v1/items/{id}");

    let mut short = MeasuredBody::new(metrics, group, four_frame_stream_body(), Some(20));
    short.frame().await.expect("a frame").expect("data");
    drop(short);
    let exposition = metrics.render();
    assert_eq!(
        (
            body_cell(&exposition, "item", "complete"),
            body_cell(&exposition, "item", "aborted")
        ),
        (0, 1),
        "5 of 20 declared bytes is an abandoned body"
    );

    let mut whole = MeasuredBody::new(metrics, group, four_frame_stream_body(), Some(20));
    for _ in 0..4 {
        whole.frame().await.expect("a frame").expect("data");
    }
    assert!(
        !http_body::Body::is_end_stream(&whole),
        "the stream does not know it has ended, which is the whole problem"
    );
    drop(whole);
    let exposition = metrics.render();
    assert_eq!(
        (
            body_cell(&exposition, "item", "complete"),
            body_cell(&exposition, "item", "aborted")
        ),
        (1, 1),
        "20 of 20 declared bytes is a delivered body"
    );
}

#[tokio::test]
async fn wrapping_a_body_preserves_its_exact_length() {
    // hyper derives Content-Length from the body's size hint when the
    // handler has not set the header, so a wrapper that reported an unknown
    // length would silently move fixed-length responses onto chunked
    // framing.
    let (app, _) = observability_probe_router();
    let response = app
        .oneshot(get("/api/v1/items/1", None))
        .await
        .expect("response");
    assert_eq!(
        http_body::Body::size_hint(response.body()).exact(),
        Some(2),
        "the wrapped body must still know it is two bytes long"
    );
}

#[tokio::test]
async fn a_server_error_is_counted_as_five_hundred_and_logged_once_at_warn() {
    let (app, metrics) = observability_probe_router();
    let before = metrics.render();
    let captured = CapturedWriter::new();
    let guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(captured.clone())
            .with_ansi(false)
            .finish(),
    );
    let failed = app
        .clone()
        .oneshot(get("/api/v1/settings", None))
        .await
        .expect("response");
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let ok = app
        .oneshot(get("/api/v1/items/1", None))
        .await
        .expect("response");
    assert_eq!(ok.status(), StatusCode::OK);
    drop(guard);

    let after = metrics.render();
    assert_eq!(
        request_cell(&after, "settings", "get", "5xx"),
        request_cell(&before, "settings", "get", "5xx") + 1
    );

    let logged = captured.text();
    assert_eq!(
        logged.matches("http request failed").count(),
        1,
        "exactly one access line, and only for the 5xx: {logged}"
    );
    assert!(logged.contains("route_group=\"settings\""), "{logged}");
    assert!(
        logged.contains("request_id="),
        "the line must carry the request id: {logged}"
    );
    assert!(logged.contains("status=500"), "{logged}");
    assert!(
        logged.contains("path=/api/v1/settings"),
        "the line must name the redacted target: {logged}"
    );
    // The ring this line lands in is bounded and is the only log the
    // product itself can show, so a successful request must stay out of it.
    assert!(
        !logged.contains("/api/v1/items/1"),
        "a 200 was logged: {logged}"
    );
}

#[tokio::test]
async fn a_refusal_storm_is_counted_exactly_and_logged_at_most_once_a_second() {
    // A fenced node refuses every request with 503. The counter must see
    // all of them and the bounded ring must not.
    let (app, metrics) = observability_probe_router();
    let before = metrics.render();
    let captured = CapturedWriter::new();
    let guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(captured.clone())
            .with_ansi(false)
            .finish(),
    );
    for _ in 0..25 {
        let refused = app
            .clone()
            .oneshot(get("/api/v1/cluster/status", None))
            .await
            .expect("response");
        assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
    drop(guard);

    let after = metrics.render();
    assert_eq!(
        request_cell(&after, "cluster", "get", "5xx"),
        request_cell(&before, "cluster", "get", "5xx") + 25,
        "every refusal must be counted"
    );
    let lines = captured.text().matches("http request failed").count();
    assert!(
        (1..=2).contains(&lines),
        "twenty-five refusals inside one second produced {lines} log lines"
    );
    assert!(
        captured.text().contains("also_suppressed="),
        "the line must say how many it stood for: {}",
        captured.text()
    );
}

#[test]
fn an_inbound_request_id_is_adopted_only_when_it_is_short_and_boring() {
    let adopt = |value: &str| {
        adopt_or_mint_request_id(Some(&HeaderValue::from_str(value).expect("header")))
            .to_str()
            .expect("ascii")
            .to_owned()
    };
    for good in ["abc123", "a-b_c", &"a".repeat(MAX_REQUEST_ID)] {
        assert_eq!(adopt(good), good);
    }
    for bad in [
        "",
        "../../etc/passwd",
        "has space",
        "semi;colon",
        "Bearer abc",
        &"a".repeat(MAX_REQUEST_ID + 1),
    ] {
        let minted = adopt(bad);
        assert_ne!(minted, bad, "{bad} was adopted");
        assert_eq!(minted.len(), 32, "a minted id is a simple uuid: {minted}");
        assert!(minted.chars().all(|c| c.is_ascii_hexdigit()), "{minted}");
    }
    assert_eq!(adopt_or_mint_request_id(None).len(), 32);
}

#[tokio::test]
async fn every_response_carries_a_request_id_and_a_rejected_one_is_never_echoed() {
    let app = test_app();
    let minted = app
        .clone()
        .oneshot(get("/healthz", None))
        .await
        .expect("response");
    let id = minted
        .headers()
        .get(REQUEST_ID_HEADER)
        .expect("every response carries an id")
        .to_str()
        .expect("ascii")
        .to_owned();
    assert_eq!(id.len(), 32);

    let adopted = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .header(REQUEST_ID_HEADER, "kodi-refresh-7")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(
        adopted
            .headers()
            .get(REQUEST_ID_HEADER)
            .expect("id")
            .to_str()
            .expect("ascii"),
        "kodi-refresh-7"
    );

    let captured = CapturedWriter::new();
    let guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(captured.clone())
            .with_ansi(false)
            .finish(),
    );
    let replaced = app
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .header(REQUEST_ID_HEADER, "Bearer sk-live-should-never-be-logged")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    drop(guard);
    let echoed = replaced
        .headers()
        .get(REQUEST_ID_HEADER)
        .expect("id")
        .to_str()
        .expect("ascii");
    assert_ne!(echoed, "Bearer sk-live-should-never-be-logged");
    assert_eq!(echoed.len(), 32);
    assert!(
        !captured.text().contains("sk-live-should-never-be-logged"),
        "the discarded id reached the log: {}",
        captured.text()
    );
}

#[tokio::test]
async fn a_request_id_is_never_a_metric_label() {
    let app = test_app();
    let _ = app
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .header(REQUEST_ID_HEADER, "corr-9f8e7d6c5b4a")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert!(!prometheus_http_request_metrics().contains("corr-9f8e7d6c5b4a"));
    assert!(!prometheus_http_store_attribution().contains("corr-9f8e7d6c5b4a"));
}

#[test]
fn the_metrics_layer_is_outside_the_capacity_gate_and_the_id_layer_is_outermost() {
    // Axum applies `.layer(...)` inner-to-outer in source order, so the
    // layer named last is the outermost. A metrics layer inside the gate
    // would count none of the 503s the gate produces for a learner, a
    // fenced node or a node in maintenance — the exact failure the series
    // exists to show. The id layer has to be outside everything that reads
    // the id back out of the request headers.
    let source = include_str!("mod.rs");
    let router = source
        .split_once("pub fn router(state: AppState) -> Router {")
        .expect("router")
        .1
        .split_once("\nconst LEARNER_ROUTE_INELIGIBLE_JSON")
        .expect("end of router")
        .0;
    let gate = router.find("cluster_capacity_gate,").expect("gate layer");
    let attribution = router
        .find("http_store_attribution,")
        .expect("attribution layer");
    let metrics = router
        .find("from_fn(http_request_metrics)")
        .expect("metrics layer");
    let id = router.find("from_fn(http_request_id)").expect("id layer");
    assert!(gate < attribution, "gate then attribution");
    assert!(attribution < metrics, "attribution then request metrics");
    assert!(metrics < id, "request id is outermost");
}

/// K-04 M2: a request whose watch writes all reported a log index offers
/// the highest as `X-Plurx-Commit-Index`; one unknown index offers
/// `unknown`, which tells the client to drop the index it echoes (review
/// of #504, finding 2); no watch write at all offers nothing, and the
/// client keeps its echo.
#[tokio::test]
async fn commit_index_header_offers_the_acknowledged_position_or_unknown() {
    let (_, state) = test_app_with_state();
    let app = Router::new()
        .route(
            "/api/v1/items/{case}/watched",
            axum::routing::post(watch_write_handler),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            http_store_attribution,
        ))
        .with_state(state);
    let header = |response: &Response| {
        response
            .headers()
            .get(extract::COMMIT_INDEX_HEADER)
            .map(|value| value.to_str().expect("ascii").to_owned())
    };
    let post = |case: &str| {
        Request::builder()
            .method("POST")
            .uri(format!("/api/v1/items/{case}/watched"))
            .body(Body::empty())
            .expect("request")
    };
    let response = app.clone().oneshot(post("two")).await.expect("two writes");
    assert_eq!(header(&response).as_deref(), Some("45"));
    let response = app
        .clone()
        .oneshot(post("unprovable"))
        .await
        .expect("unprovable write");
    assert_eq!(header(&response).as_deref(), Some("unknown"));
    let response = app.oneshot(post("none")).await.expect("no write");
    assert_eq!(header(&response), None);
}

#[test]
fn the_by_method_series_are_capped_and_the_overflow_is_counted() {
    let metrics = HttpMethodMetrics::with_cap(2);
    metrics.record(
        5,
        &[
            ("get_file", [1, 2, 0]),
            ("claim_media_session_request", [0, 0, 3]),
        ],
    );
    // `claim_media_session_request` found no room; the two series that fit
    // keep counting, and a method over the cap is counted as dropped.
    metrics.record(5, &[("get_file", [0, 1, 0]), ("get_user", [4, 0, 0])]);
    let text = metrics.render();
    let series = text
        .lines()
        .filter(|line| line.starts_with("plurx_http_store_operations_by_method_total{"))
        .collect::<Vec<_>>();
    assert_eq!(series.len(), 2, "the cap holds:\n{text}");
    assert!(series.contains(
        &"plurx_http_store_operations_by_method_total{route_group=\"playback\",class=\"local_read\",method=\"get_file\"} 1"
    ));
    assert!(series.contains(
        &"plurx_http_store_operations_by_method_total{route_group=\"playback\",class=\"authority_read\",method=\"get_file\"} 3"
    ));
    assert!(
        text.contains("plurx_http_store_operations_by_method_dropped_total 7\n"),
        "{text}"
    );
    // A request that made no Store operation records nothing.
    let empty = HttpMethodMetrics::with_cap(HTTP_METHOD_SERIES_CAP);
    empty.record(5, &[]);
    assert!(!empty
        .render()
        .lines()
        .any(|line| line.starts_with("plurx_http_store_operations_by_method_total{")),);
}

#[tokio::test]
async fn a_request_feeds_the_by_method_metric_under_its_route_group() {
    // A group of its own: the route metrics are process-wide and the sibling
    // test counts exactly one request on `home` while this one runs.
    let (_, state) = test_app_with_state();
    let app = Router::new()
        .route("/api/v1/search", axum::routing::get(recorded_store_handler))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            http_store_attribution,
        ))
        .with_state(state);
    let line = |class: &str| {
        format!(
            "plurx_http_store_operations_by_method_total{{route_group=\"search\",class=\"{class}\",method=\"validation_time_http_store_operation\"}} "
        )
    };
    let value = |text: &str, class: &str| {
        text.lines()
            .find_map(|candidate| candidate.strip_prefix(line(class).as_str()))
            .map_or(0, |count| count.parse::<u64>().expect("counter"))
    };
    let before = HTTP_ROUTE_METRICS.render();
    assert!(before.contains("# TYPE plurx_http_store_operations_by_method_total counter"));
    assert_eq!(
        app.oneshot(get("/api/v1/search", None))
            .await
            .expect("attributed request")
            .status(),
        StatusCode::OK
    );
    let after = HTTP_ROUTE_METRICS.render();
    for class in HTTP_STORE_CLASSES {
        assert_eq!(
            value(&after, class),
            value(&before, class) + 1,
            "class {class}"
        );
    }
}

#[tokio::test]
async fn metrics_route_attribution_renders_fixed_labels_and_scoped_store_counts() {
    let (_, state) = test_app_with_state();
    let app = Router::new()
        .route(
            "/api/v1/home/previews",
            axum::routing::get(recorded_store_handler),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            http_store_attribution,
        ))
        .with_state(state);
    let before = HTTP_ROUTE_METRICS.render();
    assert_eq!(
        app.oneshot(get("/api/v1/home/previews", None))
            .await
            .expect("attributed request")
            .status(),
        StatusCode::OK
    );
    let exposition = HTTP_ROUTE_METRICS.render();
    assert!(exposition.contains("# TYPE plurx_http_store_reads_total counter"));
    assert!(exposition.contains("# TYPE plurx_http_route_seconds histogram"));
    for class in HTTP_STORE_CLASSES {
        let prefix = format!(
                "plurx_http_store_reads_total{{route_group=\"home\",class=\"{class}\",role=\"standalone\"}} "
            );
        let value = |text: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(&prefix))
                .expect("fixed Store metric cell")
                .parse::<u64>()
                .expect("counter")
        };
        assert_eq!(value(&exposition), value(&before) + 1, "class {class}");
    }
    assert_eq!(
        exposition
            .lines()
            .filter(|line| line.starts_with("plurx_http_store_reads_total{"))
            .count(),
        HTTP_ROUTE_GROUPS.len() * HTTP_STORE_CLASSES.len() * HTTP_NODE_ROLES.len()
    );
    for (path, expected) in [
        ("/api/v1/auth/login", 0),
        ("/api/v1/home/previews", 1),
        ("/api/v1/libraries", 2),
        ("/api/v1/items/{id}", 3),
        ("/api/v1/search", 4),
        ("/api/v1/files/{id}/decision", 5),
        ("/api/v1/files/{id}/direct", 5),
        ("/api/v1/files/{id}/download", 5),
        ("/api/v1/files/{id}/content", 5),
        ("/api/v1/files/{id}/subs/{subtitle}", 5),
        ("/library/parts/{file_id}/{mtime}/{name}", 5),
        ("/api/v1/system/search-index/rebuild", 6),
        ("/api/v1/cluster/status", 7),
    ] {
        assert_eq!(http_route_group(path), expected, "{path}");
    }
    assert_eq!(http_route_group("/unmatched"), 8);

    assert_eq!(http_node_role(true, true, Ok(LocalServingRole::Voter)), 1);
    assert_eq!(http_node_role(true, true, Ok(LocalServingRole::Learner)), 2);
    assert_eq!(http_node_role(true, true, Ok(LocalServingRole::Fenced)), 4);
    assert_eq!(http_node_role(true, true, Err(())), 5);
    assert_eq!(http_node_role(false, true, Err(())), 3);
}

#[tokio::test]
async fn registered_routes_reach_every_non_other_attribution_family() {
    let app = test_app();
    for (group, method, path) in [
        (0, Method::POST, "/api/v1/auth/login"),
        (1, Method::GET, "/api/v1/home/previews"),
        (2, Method::GET, "/api/v1/libraries"),
        (3, Method::GET, "/api/v1/items/1"),
        (4, Method::GET, "/api/v1/search"),
        (5, Method::GET, "/api/v1/files/1/direct"),
        (6, Method::GET, "/api/v1/settings"),
        (7, Method::GET, "/api/v1/cluster/status"),
    ] {
        let before = HTTP_ROUTE_METRICS.routes
            [group * HTTP_NODE_ROLES.len()..(group + 1) * HTTP_NODE_ROLES.len()]
            .iter()
            .map(|cell| cell.count.load(Ordering::Relaxed))
            .sum::<u64>();
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .expect("request");
        let _ = app.clone().oneshot(request).await.expect("route response");
        let after = HTTP_ROUTE_METRICS.routes
            [group * HTTP_NODE_ROLES.len()..(group + 1) * HTTP_NODE_ROLES.len()]
            .iter()
            .map(|cell| cell.count.load(Ordering::Relaxed))
            .sum::<u64>();
        assert!(
            after > before,
            "registered route did not reach group {group}: {path}"
        );
    }
}

async fn ten_ms_short_deadline(request: Request<axum::body::Body>, next: Next) -> Response {
    handler_deadline(
        request,
        next,
        Duration::from_millis(10),
        DeadlineGroup::JsonShort,
    )
    .await
}

// Paused time: the 10 ms deadline and the handler's 40 ms sleep are both
// Tokio timers, so the clock reaches the deadline first by construction.
// On the wall clock a loaded runner could park this thread past both, and
// `timeout` polls the finished handler before its own expired timer.
#[tokio::test(start_paused = true)]
async fn json_short_handler_deadline_answers_503() {
    let app = Router::new()
        .route("/short", axum::routing::get(slow_test_handler))
        .layer(axum::middleware::from_fn(ten_ms_short_deadline));
    let response = app
        .oneshot(
            Request::builder()
                .uri("/short")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()[header::RETRY_AFTER], "2");
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let body: Value = serde_json::from_slice(&body).expect("JSON body");
    assert_eq!(body["code"], "handler_deadline");
    assert!(body["message"]
        .as_str()
        .is_some_and(|message| message.contains("re-read state")));
}

#[tokio::test(start_paused = true)]
async fn production_logout_fence_outlives_the_short_deadline() {
    let (_, mut state) = test_app_with_state();
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    state.cache_revocation_test_barrier = Some(Arc::clone(&barrier));
    let app = router(state);
    let token = setup_admin(&app).await;
    let request = tokio::spawn({
        let app = app.clone();
        let token = token.clone();
        async move {
            app.oneshot(post("/api/v1/auth/logout", Some(&token), json!({})))
                .await
                .expect("logout response")
        }
    });

    // `begin_digest` has acquired the real local revocation fence. Move
    // beyond the short deadline and prove the production route has not
    // cancelled it, then let the fence finish inside the long budget.
    barrier.wait().await;
    tokio::task::yield_now().await;
    tokio::time::advance(JSON_SHORT_DEADLINE + Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert!(
        !request.is_finished(),
        "logout must not be classified in the 30-second short group"
    );
    tokio::time::advance(Duration::from_secs(10)).await;
    let response = request.await.expect("logout task");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let body: Value = serde_json::from_slice(&body).expect("JSON body");
    assert_eq!(body, json!({ "ok": true }));
    assert_eq!(
        call(&app, get("/api/v1/me", Some(&token))).await.0,
        StatusCode::UNAUTHORIZED,
        "the real logout fence must leave the token revoked"
    );
}

// AppState owns the DVR capture driver it spawns, so it is built inside
// a runtime, as the daemon builds it.
#[tokio::test]
async fn route_deadline_inventory_is_total() {
    // axum does not expose a stable route-list API. Keep registrations
    // total by construction instead: every `.route` and `.nest` in
    // `router()` must be inside exactly one named group. The two aggregate
    // merges contain no registrations, and axum itself rejects duplicate
    // method/path pairs when `test_app()` constructs the router below.
    let source = include_str!("mod.rs")
        .split_once("pub fn router(state: AppState) -> Router {")
        .expect("router start")
        .1
        .split_once("const LEARNER_ROUTE_INELIGIBLE_JSON")
        .expect("router end")
        .0;
    let groups = [
        "json_short",
        "json_long",
        "media",
        "jellyfin_json",
        "plex_short",
        "plex_media",
        "public_short",
        "public_media",
    ];
    let mut current = None;
    let mut registrations = 0usize;
    let mut logout_group = None;
    let mut hls_segment_group = None;
    for (line_number, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        if let Some(group) = groups
            .iter()
            .find(|group| trimmed.starts_with(&format!("let {group} = Router::new()")))
        {
            current = Some(*group);
        } else if trimmed.starts_with("let api = Router::new()")
            || trimmed.starts_with("let plex_routes = Router::new()")
            || trimmed == "Router::new()"
        {
            current = None;
        }
        if trimmed.starts_with(".route(") || trimmed.starts_with(".nest(") {
            if trimmed == ".nest(\"/api/v1\", api)" {
                continue;
            }
            registrations += 1;
            assert!(
                current.is_some(),
                "route registration on router() line {} is outside a deadline group: {trimmed}",
                line_number + 1
            );
        }
        if trimmed == ".route(\"/auth/logout\", post(auth::logout))" {
            logout_group = current;
        }
        if trimmed == ".route(\"/hls/{session}/{segment}\", get(hls::segment))" {
            hls_segment_group = current;
        }
    }
    assert!(registrations > 100, "route inventory unexpectedly shrank");
    assert_eq!(logout_group, Some("json_long"));
    assert_eq!(
        hls_segment_group,
        Some("media"),
        "the production HLS body route must remain deadline-free"
    );
    let _ = test_app();
}

fn literal_route_patterns(source: &str) -> Vec<&str> {
    let mut routes = Vec::new();
    let mut cursor = 0;
    while let Some(relative) = source[cursor..].find(".route") {
        let after_name = cursor + relative + ".route".len();
        let Some(open_relative) = source[after_name..].find('(') else {
            break;
        };
        let mut value = after_name + open_relative + 1;
        while source
            .as_bytes()
            .get(value)
            .is_some_and(u8::is_ascii_whitespace)
        {
            value += 1;
        }
        if source.as_bytes().get(value) == Some(&b'"') {
            let value_start = value + 1;
            let value_end = source[value_start..]
                .find('"')
                .map(|offset| value_start + offset)
                .expect("route literal terminates");
            routes.push(&source[value_start..value_end]);
            cursor = value_end + 1;
        } else {
            // Constant paths are covered by exact guards in
            // `http_route_group`; this inventory's job is to make every
            // newly registered literal fail closed.
            cursor = value;
        }
    }
    routes
}

#[test]
fn every_registered_literal_route_has_an_explicit_group() {
    let source = include_str!("mod.rs");
    let router = source
        .split_once("pub fn router(state: AppState) -> Router {")
        .expect("router start")
        .1
        .split_once("const LEARNER_ROUTE_INELIGIBLE_JSON")
        .expect("router end")
        .0;
    let spans = [
        ("let json_short", "let json_long", "/api/v1"),
        ("let json_long", "let media", "/api/v1"),
        ("let media", "let api", "/api/v1"),
        ("let jellyfin_json", "let plex_short", ""),
        ("let plex_short", "let plex_media", ""),
        ("let plex_media", "let plex_routes", ""),
        ("let public_short", "let public_media", ""),
        ("let public_media", "Router::new()", ""),
    ];
    for (start, end, prefix) in spans {
        let block = router
            .split_once(start)
            .unwrap_or_else(|| panic!("missing route group {start}"))
            .1
            .split_once(end)
            .unwrap_or_else(|| panic!("missing route group end {end}"))
            .0;
        for route in literal_route_patterns(block) {
            let matched = format!("{prefix}{route}");
            assert_ne!(
                http_route_group(&matched),
                8,
                "registered MatchedPath is unclassified: {matched}"
            );
        }
    }
    for (source, prefix) in [
        (include_str!("jellyfin.rs"), "/jellyfin"),
        (include_str!("dvr.rs"), "/api/v1/dvr"),
        (
            include_str!("library_channels.rs"),
            "/api/v1/library-channels",
        ),
    ] {
        for route in literal_route_patterns(source) {
            let matched = if route.starts_with("/library-channels") {
                format!("/api/v1{route}")
            } else {
                format!("{prefix}{route}")
            };
            assert_ne!(
                http_route_group(&matched),
                8,
                "nested registered MatchedPath is unclassified: {matched}"
            );
        }
    }
}

/// Every registered session, Live TV and offline HLS object route lands in a
/// `plurx_hls_requests_total` class, so a new playlist or media route cannot
/// be served uncounted while the split baseline is being compared.
#[test]
fn every_registered_hls_object_route_has_a_request_class() {
    let source = include_str!("mod.rs");
    let router = source
        .split_once("pub fn router(state: AppState) -> Router {")
        .expect("router start")
        .1
        .split_once("const LEARNER_ROUTE_INELIGIBLE_JSON")
        .expect("router end")
        .0;
    let mut checked = 0;
    for route in literal_route_patterns(router) {
        let covered = [
            "/hls/{session}/",
            "/live-tv/sessions/{capability}/",
            "/offline/media/{token}/",
        ]
        .iter()
        .any(|prefix| route.starts_with(prefix));
        let object = route.ends_with(".m3u8")
            || route.ends_with("/{segment}")
            || route.ends_with("/{object}");
        if !covered || !object {
            continue;
        }
        let path = route
            .replace("{session}", "s")
            .replace("{capability}", "c")
            .replace("{token}", "t")
            .replace("{index}", "0")
            .replace("{role}", "video")
            .replace("{rendition}", "r")
            .replace("{kind}", "segment")
            .replace("{segment}", "seg00001.m4s")
            .replace("{object}", "00001.m4s");
        let matched = format!("/api/v1{route}");
        assert!(
            hls_request_metrics::classify(&Method::GET, &matched, &format!("/api/v1{path}"))
                .is_some(),
            "registered HLS object route has no request class: {matched}"
        );
        checked += 1;
    }
    assert!(
        checked >= 15,
        "the router scan found only {checked} HLS object routes"
    );
}

#[test]
fn learner_route_matrix_admits_only_bounded_reads_and_node_local_media() {
    for path in [
        "/api/v1/libraries",
        "/api/v1/libraries/7/items",
        "/api/v1/items/9",
        "/api/v1/hubs",
        "/api/v1/home/previews",
        "/library/sections",
        "/identity",
        "/library",
        "/library/sections/2/all",
        "/library/metadata/8",
        "/api/v1/files/8/decision",
        "/api/v1/files/8/hls/start",
        "/api/v1/hls/session/index.m3u8",
        crate::media_pool::SNAPSHOT_PATH,
        internal_clock::PATH,
        internal_activity::PATH,
    ] {
        assert!(learner_route_eligible(&Method::GET, path), "{path}");
    }
    // The split web shell's assets are ordinary static GETs: a learner and
    // a node in maintenance both still serve them, or the UI that is asking
    // what is wrong cannot load. Both gates read `uri.path()`, so the
    // `?v=<hash>` never reaches them — asserted with and without it so a
    // future gate that starts matching whole URIs fails here.
    for path in [
        "/assets/core/api.js",
        "/assets/core/api.js?v=0123456789abcdef",
        "/assets/app.css",
    ] {
        assert!(learner_route_eligible(&Method::GET, path), "{path}");
        assert!(
            maintenance_route_eligible(&Method::GET, path),
            "maintenance {path}"
        );
    }
    for (method, path) in [
        (Method::GET, "/api/v1/search"),
        (Method::GET, "/api/v1/settings"),
        (Method::GET, "/api/v1/live-tv/readiness"),
        (Method::GET, "/api/v1/live-tv/channels"),
        (Method::GET, "/api/v1/live-tv/guide"),
        (Method::POST, "/api/v1/live-tv/readiness/refresh"),
        (Method::POST, "/api/v1/live-tv/guide/refresh"),
        (Method::POST, crate::live_tv::SNAPSHOT_PATH),
        // Advisory administration, and its cluster rows read the local
        // applied roster. A learner answering it would report a roster
        // view nobody asked this node for.
        (Method::GET, "/api/v1/developer/readiness"),
        (Method::POST, "/api/v1/libraries"),
        (Method::POST, "/api/v1/cluster/join-tokens"),
        (Method::POST, "/api/v1/cluster/learner-join-tokens"),
        (Method::POST, "/api/v1/cluster/nodes/node-b/promote"),
        (Method::DELETE, "/api/v1/cluster/nodes/node-b"),
        (Method::POST, "/api/v1/trakt/sync"),
        (Method::POST, "/api/v1/system/search-index/rebuild"),
        (Method::PUT, "/api/v1/files/8/audio-offset"),
        (Method::POST, "/api/v1/files/8/offline-packages"),
        (Method::DELETE, "/api/v1/offline/packages/pkg-8"),
        (Method::PUT, "/api/v1/offline/packages/pkg-8/lease"),
        (Method::POST, "/api/v1/offline/packages/pkg-8/complete"),
    ] {
        assert!(!learner_route_eligible(&method, path), "{method} {path}");
    }
    for (method, path) in [
        (Method::POST, "/api/v1/files/8/hls/sessions"),
        // The caps-v2 decision read. A learner that answers the GET and
        // refuses the POST would break playback for exactly the clients
        // that have migrated, and nothing else in this matrix would say so.
        (Method::POST, "/api/v1/files/8/decision"),
        (Method::POST, "/api/v1/hls/session-8/control"),
        (Method::POST, "/api/v1/hls/session-8/quality-control"),
        // A learner entry node and a learner-owned continuous session
        // must both accept schedule mutations, and a learner must be
        // able to start the family it would serve.
        (Method::POST, "/api/v1/hls/session-8/quality-schedule"),
        (Method::POST, hls::QUALITY_SCHEDULE_PATH),
        (Method::POST, "/api/v1/files/8/hls/continuous-sessions"),
        (Method::POST, "/api/v1/files/8/hls/continuous-candidates"),
        (Method::DELETE, "/api/v1/hls/session-8"),
        (Method::GET, "/api/v1/live-tv/sessions/cap/index.m3u8"),
        (
            Method::GET,
            "/api/v1/live-tv/sessions/cap/segment-000001.ts",
        ),
        (Method::GET, "/api/v1/live-tv/sessions/cap/status"),
        (Method::PUT, "/api/v1/live-tv/sessions/cap/keepalive"),
        (Method::DELETE, "/api/v1/live-tv/sessions/cap"),
        (Method::POST, crate::live_tv::RESOURCE_PATH),
        (Method::POST, crate::live_tv::STOP_PATH),
        (Method::POST, crate::media_sessions::START_PATH),
        (Method::POST, crate::media_sessions::ACTIVATE_PATH),
        (Method::POST, crate::media_sessions::ABORT_PATH),
        (Method::POST, crate::media_sessions::CONTROL_PATH),
        (Method::POST, hls::QUALITY_CONTROL_PATH),
        // The relay was in the matrix and had never been asserted. It is
        // the highest-traffic path a learner ingress originates: every
        // segment of media owned by another node goes through it.
        (Method::POST, crate::media_sessions::RELAY_PATH),
        (Method::POST, crate::shared_cache::CANARY_PATH),
        (Method::POST, internal_auth_revocation::PATH),
        (Method::POST, internal_activity::SOURCE_STOP_PATH),
        // Peer hydration of a fragment index. `media_peers()` names
        // learners, so refusing this at the route matrix made the
        // directory point at a closed door.
        (
            Method::GET,
            "/internal/media/fragment-index/abc123def456abc123def456abc123de",
        ),
        (Method::GET, "/internal/media/subtitle-source/7/2/webvtt"),
        (Method::POST, crate::subtitle_ranges::PATH),
    ] {
        assert!(learner_route_eligible(&method, path), "{method} {path}");
    }
    // Peer hydration of a v3 copy index uses the same learner-inclusive
    // directory, and admits exactly one source key and one blob digest.
    let contract_key = "a".repeat(64);
    let blob_sha256 = "b".repeat(64);
    let copy_index = crate::copy_index_v3::peer_path(&contract_key, &blob_sha256);
    assert_eq!(
        copy_index,
        format!("/internal/media/copy-index-v3/{contract_key}/{blob_sha256}")
    );
    assert!(learner_route_eligible(&Method::GET, &copy_index));
    assert!(!learner_route_eligible(&Method::POST, &copy_index));
    for path in [
        crate::copy_index_v3::PEER_PATH_PREFIX.to_owned(),
        format!("/internal/media/copy-index-v3/{contract_key}"),
        format!("/internal/media/copy-index-v3/{contract_key}/"),
        format!("/internal/media/copy-index-v3/{contract_key}/{blob_sha256}/extra"),
        format!("/internal/media/copy-index-v3/{contract_key}/../{blob_sha256}"),
        "/internal/media/copy-index-v3/abc123/def456".to_owned(),
    ] {
        assert!(!learner_route_eligible(&Method::GET, &path), "{path}");
    }
    // The prefix admits exactly one key and nothing deeper or emptier.
    for path in [
        crate::fragment_index_cluster::PEER_PATH_PREFIX,
        "/internal/media/fragment-index/abc123/../../etc",
        "/internal/media/fragment-index/abc123/extra",
    ] {
        assert!(!learner_route_eligible(&Method::GET, path), "{path}");
    }
    assert!(!learner_route_eligible(
        &Method::POST,
        "/internal/media/fragment-index/abc123def456abc123def456abc123de"
    ));
    for path in [
        "/internal/media/subtitle-source/7/2",
        "/internal/media/subtitle-source/7/2/raw",
        "/internal/media/subtitle-source/7/2/sup/extra",
        "/internal/media/subtitle-source/0/2/sup",
        "/internal/media/subtitle-source/7/-1/sup",
    ] {
        assert!(!learner_route_eligible(&Method::GET, path), "{path}");
    }
    assert!(!learner_route_eligible(
        &Method::POST,
        "/internal/media/subtitle-source/7/2/sup"
    ));
    for (method, path) in [
        (Method::POST, internal_activity::PATH),
        (Method::GET, internal_activity::SOURCE_STOP_PATH),
        (Method::GET, "/_internal/v1/activity-snapshot/other"),
        (
            Method::POST,
            "/_internal/v1/activity-source-processed-stop/other",
        ),
    ] {
        assert!(!learner_route_eligible(&method, path), "{method} {path}");
    }
}

#[test]
fn maintenance_route_matrix_keeps_admin_and_existing_sessions_but_blocks_new_work() {
    for (method, path) in [
        (Method::GET, "/healthz"),
        (Method::GET, "/readyz"),
        (Method::GET, "/api/v1/cluster/nodes"),
        (Method::GET, "/api/v1/cluster/status"),
        (Method::GET, "/api/v1/cluster/support-bundle"),
        (Method::GET, cluster_operations::INTERNAL_PATH),
        (Method::GET, internal_activity::PATH),
        (Method::POST, internal_auth_revocation::PATH),
        (Method::POST, internal_activity::SOURCE_STOP_PATH),
        (Method::POST, "/api/v1/auth/login"),
        (Method::POST, "/api/v1/auth/logout"),
        // Read beside /me so a client signed in to a node under
        // maintenance still lists only the sections that are on.
        (Method::GET, "/api/v1/features"),
        (Method::POST, "/api/v1/cluster/election"),
        (Method::DELETE, "/api/v1/cluster/nodes/node-b/maintenance"),
        (
            Method::DELETE,
            "/api/v1/cluster/nodes/node-b/restart-preparation",
        ),
        (Method::GET, "/api/v1/hls/session/index.m3u8"),
        (Method::GET, "/api/v1/publication/session/chapter.xhtml"),
        (Method::DELETE, "/api/v1/hls/session"),
        (Method::POST, "/api/v1/hls/session/quality-control"),
        // An existing continuous session keeps streaming in maintenance,
        // so its schedule (public and owner relay) stays reachable.
        (Method::POST, "/api/v1/hls/session/quality-schedule"),
        (Method::POST, hls::QUALITY_SCHEDULE_PATH),
        (Method::POST, crate::media_sessions::ABORT_PATH),
        (Method::POST, crate::media_sessions::CONTROL_PATH),
        (Method::POST, hls::QUALITY_CONTROL_PATH),
        (Method::GET, "/api/v1/live-tv/sessions/cap/index.m3u8"),
        (
            Method::GET,
            "/api/v1/live-tv/sessions/cap/segment-000001.ts",
        ),
        (Method::GET, "/api/v1/live-tv/sessions/cap/status"),
        (Method::PUT, "/api/v1/live-tv/sessions/cap/keepalive"),
        (Method::DELETE, "/api/v1/live-tv/sessions/cap"),
        (Method::POST, crate::live_tv::RESOURCE_PATH),
        (Method::POST, crate::live_tv::STOP_PATH),
        // A viewer must be able to let go of a tuner, or rejoin the stream
        // they already hold, precisely while the node is being worked on.
        (Method::POST, crate::live_tv::RETIRE_PATH),
        (Method::POST, crate::live_tv::RESUME_PATH),
        (Method::POST, crate::live_tv::START_STATE_PATH),
        (
            Method::DELETE,
            "/api/v1/live-tv/starts/0123456789abcdef0123456789abcdef",
        ),
        (
            Method::POST,
            "/api/v1/live-tv/starts/0123456789abcdef0123456789abcdef/resume",
        ),
    ] {
        assert!(maintenance_route_eligible(&method, path), "{method} {path}");
    }
    for (method, path) in [
        (Method::GET, "/api/v1/libraries"),
        (Method::GET, "/api/v1/files/8/decision"),
        // Both spellings of the decision read behave the same in
        // maintenance: refused. A node draining for a restart is not a
        // node that should be handing out playback plans, whichever verb
        // the client used to ask.
        (Method::POST, "/api/v1/files/8/decision"),
        (Method::GET, "/api/v1/files/8/direct"),
        (Method::POST, "/api/v1/files/8/hls/sessions"),
        (Method::POST, "/api/v1/files/8/hls/continuous-sessions"),
        (Method::POST, "/api/v1/files/8/hls/continuous-candidates"),
        (Method::POST, crate::media_sessions::START_PATH),
        (Method::POST, crate::media_sessions::ACTIVATE_PATH),
        (Method::GET, "/api/v1/live-tv/readiness"),
        (Method::GET, "/api/v1/live-tv/channels"),
        (Method::GET, "/api/v1/live-tv/guide"),
        (Method::POST, "/api/v1/live-tv/readiness/refresh"),
        (Method::GET, "/api/v1/developer/readiness"),
        (Method::POST, "/api/v1/live-tv/guide/refresh"),
        (Method::POST, crate::live_tv::SNAPSHOT_PATH),
        (Method::POST, crate::live_tv::START_PATH),
        (Method::POST, crate::live_tv::ACTIVATE_PATH),
        (Method::POST, crate::live_tv::GUIDE_PATH),
        (Method::POST, internal_activity::PATH),
        (Method::GET, internal_activity::SOURCE_STOP_PATH),
        (Method::GET, "/_internal/v1/activity-snapshot/other"),
        (
            Method::POST,
            "/_internal/v1/activity-source-processed-stop/other",
        ),
        (Method::POST, "/api/v1/cluster/join-tokens"),
        (Method::DELETE, "/api/v1/cluster/nodes/node-b"),
        (Method::POST, "/api/v1/libraries"),
    ] {
        assert!(
            !maintenance_route_eligible(&method, path),
            "{method} {path}"
        );
    }
}

/// The capabilities document is bounded before the handler walks it.
///
/// `from_caps_v2` iterates every `video` entry and every `learned_limits`
/// entry synchronously inside an async handler. On axum's 2 MiB default
/// that is an authenticated caller choosing how long to pin a worker
/// thread; 64 KiB is more than any real client needs and the walk is then
/// bounded by construction.
#[tokio::test]
async fn the_capabilities_document_is_bounded_before_it_is_walked() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let oversized = Request::builder()
        .method("POST")
        .uri("/api/v1/files/8/decision")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {admin}"))
        .body(Body::from(format!(
            "{{\"caps\":{{\"v\":2,\"video\":[],\"audio\":[],\"containers\":[\"{}\"]}}}}",
            "m".repeat(96 * 1024)
        )))
        .expect("oversized decision request");
    assert_eq!(
        app.clone()
            .oneshot(oversized)
            .await
            .expect("response")
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );

    // …and an ordinary document is not refused by the limit. It reaches
    // the handler and fails on the missing file, which is exactly as far
    // as this test can see and exactly far enough.
    let ordinary = Request::builder()
        .method("POST")
        .uri("/api/v1/files/8/decision")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {admin}"))
        .body(Body::from(
            r#"{"caps":{"v":2,"video":[{"codec":"hevc","present":["sdr","pq"]}],
                    "audio":["aac"],"containers":["mp4"]}}"#,
        ))
        .expect("ordinary decision request");
    assert_ne!(
        app.clone()
            .oneshot(ordinary)
            .await
            .expect("response")
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );

    // A document version this server cannot read is refused outright
    // rather than guessed at: reading a v3 client's fields as if they
    // meant what v2's mean is how a device is handed a stream it never
    // claimed.
    let future = Request::builder()
        .method("POST")
        .uri("/api/v1/files/8/decision")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {admin}"))
        .body(Body::from(
            r#"{"caps":{"v":3,"video":[],"audio":[],"containers":[]}}"#,
        ))
        .expect("future decision request");
    assert_eq!(
        app.oneshot(future).await.expect("response").status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn playback_control_routes_reject_oversized_bodies_before_handler_work() {
    let app = test_app();
    let session = uuid::Uuid::new_v4();
    let public = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/hls/{session}/control"))
        .header("content-type", "application/json")
        .body(Body::from(vec![
            b'x';
            crate::playback_control::MAX_REQUEST_BYTES
                + 1
        ]))
        .expect("public control request");
    assert_eq!(
        app.clone()
            .oneshot(public)
            .await
            .expect("response")
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );

    let internal = Request::builder()
        .method("POST")
        .uri(crate::media_sessions::CONTROL_PATH)
        .header("content-type", "application/json")
        .body(Body::from(vec![
            b'x';
            crate::playback_control::MAX_RELAY_BYTES + 1
        ]))
        .expect("internal control request");
    assert_eq!(
        app.oneshot(internal).await.expect("response").status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

#[tokio::test]
async fn quality_control_routes_bound_bodies_and_require_peer_auth() {
    let app = test_app();
    for path in [
        format!("/api/v1/hls/{}/quality-control", uuid::Uuid::new_v4()),
        hls::QUALITY_CONTROL_PATH.to_owned(),
    ] {
        let oversized = Request::builder()
            .method("POST")
            .uri(&path)
            .header("content-type", "application/json")
            .body(Body::from(vec![b'x'; hls::QUALITY_CONTROL_MAX_BYTES + 1]))
            .expect("quality control test request or response");
        assert_eq!(
            app.clone()
                .oneshot(oversized)
                .await
                .expect("quality control test request or response")
                .status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
    }
    let unsigned = Request::builder()
        .method("POST")
        .uri(hls::QUALITY_CONTROL_PATH)
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .expect("quality control test request or response");
    assert_eq!(
        app.oneshot(unsigned)
            .await
            .expect("quality control test request or response")
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn quality_schedule_routes_bound_bodies_and_require_peer_auth() {
    let app = test_app();
    for path in [
        format!("/api/v1/hls/{}/quality-schedule", uuid::Uuid::new_v4()),
        hls::QUALITY_SCHEDULE_PATH.to_owned(),
    ] {
        let request = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(vec![b'x'; hls::QUALITY_SCHEDULE_MAX_BYTES + 1]))
            .expect("oversized schedule");
        assert_eq!(
            app.clone()
                .oneshot(request)
                .await
                .expect("response")
                .status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
    }
    let unsigned = Request::builder()
        .method("POST")
        .uri(hls::QUALITY_SCHEDULE_PATH)
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .expect("unsigned schedule");
    assert_eq!(
        app.oneshot(unsigned).await.expect("response").status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn retain_output_routes_bound_bodies_and_require_peer_auth() {
    let app = test_app();
    for path in [
        format!("/api/v1/hls/{}/retain-output", uuid::Uuid::new_v4()),
        hls::RETAIN_OUTPUT_PATH.to_owned(),
    ] {
        let request = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(vec![b'x'; hls::RETAIN_OUTPUT_MAX_BYTES + 1]))
            .expect("oversized retain-output");
        assert_eq!(
            app.clone()
                .oneshot(request)
                .await
                .expect("response")
                .status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
    }
    let relay = serde_json::json!({
        "session_id": uuid::Uuid::new_v4().to_string(),
        "expected_owner_node_id": "any-node",
    });
    let unsigned = Request::builder()
        .method("POST")
        .uri(hls::RETAIN_OUTPUT_PATH)
        .header("content-type", "application/json")
        .body(Body::from(relay.to_string()))
        .expect("unsigned relay");
    assert_eq!(
        app.oneshot(unsigned).await.expect("response").status(),
        StatusCode::UNAUTHORIZED,
        "the owner relay is peer-authenticated"
    );
}

#[test]
fn trace_targets_omit_queries_and_redact_capability_paths() {
    let ordinary: Uri = "/api/v1/search?q=secret&X-Plex-Token=credential"
        .parse()
        .expect("uri");
    assert_eq!(safe_trace_target(&ordinary), "/api/v1/search");

    let offline: Uri = "/api/v1/offline/media/abcdef/master.m3u8?token=other"
        .parse()
        .expect("uri");
    assert_eq!(
        safe_trace_target(&offline),
        "/api/v1/offline/media/[REDACTED]/master.m3u8"
    );

    let hls: Uri = "/api/v1/hls/session-secret/seg00001.ts"
        .parse()
        .expect("uri");
    assert_eq!(
        safe_trace_target(&hls),
        "/api/v1/hls/[REDACTED]/seg00001.ts"
    );

    for path in [
        "/jellyfin/Videos/item/play-secret/hls/seg00001.ts?ApiKey=credential",
        "/JELLYFIN/VIDEOS/item/play-secret/HLS/seg00001.ts?apikey=credential",
    ] {
        let uri: Uri = path.parse().expect("compatibility HLS URI");
        let target = safe_trace_target(&uri);
        assert!(!target.contains("play-secret") && !target.contains("credential"));
    }

    let publication: Uri = "/api/v1/publication/session-secret/OEBPS/chapter.xhtml"
        .parse()
        .expect("uri");
    assert_eq!(
        safe_trace_target(&publication),
        "/api/v1/publication/[REDACTED]/OEBPS/chapter.xhtml"
    );

    // A public start id is not a capability, but it derives one through
    // replay and resume, so the access log must not carry it either.
    let retire: Uri = "/api/v1/live-tv/starts/0123456789abcdef0123456789abcdef"
        .parse()
        .expect("uri");
    assert_eq!(
        safe_trace_target(&retire),
        "/api/v1/live-tv/starts/[REDACTED]"
    );
    let resume: Uri = "/api/v1/live-tv/starts/0123456789abcdef0123456789abcdef/resume"
        .parse()
        .expect("uri");
    assert_eq!(
        safe_trace_target(&resume),
        "/api/v1/live-tv/starts/[REDACTED]/resume"
    );

    // The marker only redacts under `live-tv`; an unrelated route that
    // happens to contain the word keeps its shape.
    let elsewhere: Uri = "/api/v1/library-channels/starts/summary"
        .parse()
        .expect("uri");
    assert_eq!(
        safe_trace_target(&elsewhere),
        "/api/v1/library-channels/starts/summary"
    );
}

fn compact_handler(source: &str, start: &str, end: &str) -> String {
    source
        .split_once(start)
        .unwrap_or_else(|| panic!("missing handler boundary {start}"))
        .1
        .split_once(end)
        .unwrap_or_else(|| panic!("missing handler boundary {end}"))
        .0
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect()
}

fn assert_catalogue_methods(handler: &str, methods: &[&str]) {
    for method in methods {
        assert!(
            handler.contains(&format!("state.catalogue.{method}")),
            "eligible handler no longer routes {method} through CatalogueReader"
        );
        assert!(
            !handler.contains(&format!("state.store.{method}")),
            "eligible handler routes {method} directly through Authority"
        );
    }
}

fn async_store_call_inventory(source: &str) -> Vec<String> {
    let source = source
        .split("\n#[cfg(test)]\nmod tests")
        .next()
        .unwrap_or(source);
    let mut inventory = Vec::new();
    let mut cursor = 0;
    while let Some(relative) = source[cursor..].find("async fn ") {
        let function_start = cursor + relative + "async fn ".len();
        let name_end = source[function_start..]
            .find(|character: char| !character.is_ascii_alphanumeric() && character != '_')
            .map(|offset| function_start + offset)
            .expect("async function name terminates");
        let name = &source[function_start..name_end];
        let body_start = source[name_end..]
            .find('{')
            .map(|offset| name_end + offset)
            .expect("async function has a body");
        let mut depth = 0_u32;
        let mut body_end = None;
        for (offset, byte) in source.as_bytes()[body_start..].iter().enumerate() {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        body_end = Some(body_start + offset + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        let body_end = body_end.expect("async function braces balance");
        let compact = source[body_start..body_end]
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect::<String>();
        let mut call_cursor = 0;
        while let Some(relative) = compact[call_cursor..].find("state.") {
            let start = call_cursor + relative + "state.".len();
            let Some((owner, method_start)) =
                ["store.", "catalogue."].into_iter().find_map(|owner| {
                    compact[start..]
                        .starts_with(owner)
                        .then_some((owner, start + owner.len()))
                })
            else {
                call_cursor = start;
                continue;
            };
            let method_end = compact[method_start..]
                .find(|character: char| !character.is_ascii_alphanumeric() && character != '_')
                .map_or(compact.len(), |offset| method_start + offset);
            inventory.push(format!(
                "{name}:{}.{method}",
                owner.trim_end_matches('.'),
                method = &compact[method_start..method_end]
            ));
            call_cursor = method_end;
        }
        cursor = body_end;
    }
    inventory
}

fn assert_exact_store_inventory(source: &str, expected: &[&str]) {
    assert_eq!(
            async_store_call_inventory(source),
            expected,
            "every Store/Catalogue call must be assigned to an exact handler/helper and consistency role"
        );
}

#[test]
fn bounded_catalogue_handler_inventory_keeps_reads_and_mutations_separate() {
    let browse = include_str!("browse.rs");
    assert_catalogue_methods(
        &compact_handler(
            browse,
            "pub async fn list_items",
            "pub async fn item_detail",
        ),
        &[
            "get_library",
            "list_top_items_filtered",
            "offloaded_leaf_counts",
            "watch_summary",
            "item_max_heights",
            "item_media_facts",
            "child_counts",
        ],
    );
    assert_catalogue_methods(
        &compact_handler(
            browse,
            "pub async fn item_detail",
            "pub async fn home_previews",
        ),
        &[
            "get_item",
            "get_item_children",
            "item_media_facts",
            "files_for_item",
            "get_file_probe_json",
            "watch_summary",
            "display_settings",
        ],
    );
    // The cluster-artefact fallback is a catalogue read too (drill F5,
    // 2026-10-11: it was two Authority reads on every item page). Item
    // detail answers it through the shared coverage rule, which hands the
    // reader to the VOD layer; that must read through it and never
    // through its own Store handle.
    let item_detail = compact_handler(
        browse,
        "pub async fn item_detail",
        "pub async fn home_previews",
    );
    assert!(item_detail.contains("vod_index_coverage(&state,"));
    let coverage = compact_handler(
        browse,
        "pub(crate) async fn vod_index_coverage",
        "pub(crate) use crate::vodserve::index_refusal::index_refusal_summary;",
    );
    assert!(coverage.contains(".cluster_index_availability(&state.catalogue,&lookups)"));
    // Its two display settings are one bounded read, not two Authority
    // reads through the transcode manager's own Store handle.
    assert!(!item_detail.contains("state.transcode.lang_prefs()"));
    assert!(!item_detail.contains("state.transcode.dv_convert_enabled()"));
    let construct: String = include_str!("../../../plurxd-media-core/src/vod/serve/construct.rs")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let availability = construct
        .split_once("pub(crate)asyncfncluster_index_availability(")
        .expect("batched cluster availability")
        .1
        .split_once("pub(super)asyncfntry_cluster_fragment_index(")
        .expect("batched cluster availability boundary")
        .0;
    assert!(availability.contains("catalogue.cluster_fragment_index_availability(node_id,chunk)"));
    assert!(!availability.contains("store.cluster_fragment_index_availability"));
    assert_catalogue_methods(
        &compact_handler(browse, "pub async fn home_previews", "pub async fn hubs"),
        &[
            "list_libraries",
            "home_preview_pages",
            "watch_summary",
            "item_max_heights",
            "child_counts",
        ],
    );
    assert_catalogue_methods(
        &compact_handler(browse, "pub async fn hubs", "pub async fn search"),
        &[
            "progress_rails",
            "recently_added",
            "child_counts",
            "item_max_heights",
        ],
    );
    // K-04 M2: every watch-state read on the browse path goes through the
    // reader's read-your-write fence. None may reach the Store directly,
    // where it would be neither fenced nor counted as one read.
    let watch_helper = compact_handler(browse, "async fn watch_lookup", "fn annotate_with_counts");
    assert!(watch_helper.contains("state.catalogue.watch_map"));
    let browse_source = browse
        .split("\n#[cfg(test)]\nmod tests")
        .next()
        .unwrap_or(browse);
    let browse_compact: String = browse_source
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    for direct in [
        "state.store.watch_map",
        "state.store.watch_rollup",
        "state.store.watch_rollups",
        "state.store.watch_summary",
        "state.store.continue_watching",
        "state.store.next_up",
        "state.store.progress_rails",
    ] {
        assert!(
            !browse_compact.contains(direct),
            "browse reads watch state around the fence: {direct}"
        );
    }
    assert_catalogue_methods(
        // The whole handler, through its `tag:` early return.
        &compact_handler(browse, "pub async fn search", "#[cfg(test)]"),
        &["search_items"],
    );

    let libraries = include_str!("libraries.rs");
    assert_catalogue_methods(
        &compact_handler(libraries, "pub async fn list", "pub async fn create"),
        &["list_libraries"],
    );
    for mutation in [
        "state.store.create_library",
        "state.store.update_library",
        "state.store.set_library_schedule",
        "state.store.delete_library",
        "state.store.reset_library_root_fingerprint",
    ] {
        assert!(libraries
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .contains(mutation));
    }

    let plex = include_str!("plex.rs");
    assert_catalogue_methods(
        &compact_handler(plex, "pub async fn sections", "async fn views"),
        &["list_libraries"],
    );
    assert_catalogue_methods(
        &compact_handler(plex, "async fn visible_item", "async fn element_for"),
        &["get_item", "get_library"],
    );
    assert_catalogue_methods(
        &compact_handler(plex, "async fn element_for", "pub async fn section_all"),
        &["files_for_item", "get_item_children"],
    );
    assert_catalogue_methods(
        &compact_handler(plex, "pub async fn section_all", "pub async fn metadata"),
        &["get_library", "list_top_items_filtered"],
    );
    assert_catalogue_methods(
        &compact_handler(plex, "pub async fn children", "pub async fn part"),
        &["get_item_children"],
    );
    assert_catalogue_methods(
        &compact_handler(plex, "pub async fn part", "pub async fn image"),
        &["get_file"],
    );
    let image = compact_handler(plex, "pub async fn image", "pub async fn photo_transcode");
    assert!(image.contains("visible_item(&state"));
    assert!(!image.contains("state.store."));
    assert_catalogue_methods(
        &compact_handler(
            plex,
            "pub async fn photo_transcode",
            "pub async fn timeline",
        ),
        &["get_item"],
    );
    let timeline = compact_handler(plex, "pub async fn timeline", "pub async fn scrobble");
    assert!(timeline.contains("state.store.get_item"));
    assert!(!timeline.contains("state.catalogue.get_item"));
    assert!(timeline.contains("state.progress.put"));
    let scrobble = compact_handler(plex, "pub async fn scrobble", "pub async fn unscrobble");
    assert!(scrobble.contains("state.store.get_item"));
    assert!(scrobble.contains("state.store.set_watched_tree"));
    assert!(!scrobble.contains("state.catalogue.get_item"));
    let unscrobble = compact_handler(plex, "pub async fn unscrobble", "pub struct ScrobbleQuery");
    assert!(unscrobble.contains("state.store.get_item"));
    assert!(unscrobble.contains("state.store.set_watched_tree"));
    assert!(!unscrobble.contains("state.catalogue.get_item"));
    let plex_search = compact_handler(plex, "pub async fn search", "fn version");
    assert!(plex_search.contains("state.catalogue.search_items"));
    assert!(!plex_search.contains("state.store.search_items"));

    // Fail closed over the full production async-function boundary for
    // every M1-added surface. A new Store/Catalogue call, a moved call, a
    // duplicate call or a consistency-role change all alter this exact
    // ordered multiset and require an explicit classification here.
    assert_exact_store_inventory(
        include_str!("photos.rs"),
        &["serve:store.get_item", "serve:store.files_for_item"],
    );
    assert_exact_store_inventory(
        include_str!("images.rs"),
        &[
            "shared_materialize_original:store.source_art_snapshot",
            "shared_artwork_asset:store.source_art_snapshot",
            "sweep_content_orphans:store.referenced_artwork_filenames",
            "sweep_content_orphans:store.artwork_filename_is_referenced",
            "sweep_content_orphans:store.prune_unreferenced_book_cover_origins",
            // The derivative sweep's only catalogue call. It is a
            // background, node-local read of the artwork inventory — the
            // same eventual read `sweep_orphan_artwork` makes, not an
            // authority read and not a mutation. It decides retention
            // only: a source the read has not yet caught up to keeps its
            // derivatives, so a stale answer costs disk until the next
            // pass and can never delete a live grid cache.
            "sweep_derived_orphans:store.items_with_artwork",
            // Retention authority for durable artwork: keep advertised
            // holders and in-flight attempt directories during cache GC.
            "sweep_derived_orphans:store.artwork_locations",
            "sweep_derived_orphans:store.background_job",
            "materialize_once:store.items_with_artwork_page",
        ],
    );
    assert_exact_store_inventory(
        include_str!("reading.rs"),
        &[
            // `book_file` is shared by GET and mutations: these are
            // authority pre-mutation/ownership reads, not candidates.
            "book_file:store.get_item",
            "book_file:store.get_file",
            "get_state:store.reading_state",
            "put_state:store.put_reading_state",
            "delete_state:store.delete_reading_state",
        ],
    );
    assert_exact_store_inventory(
        include_str!("dvr.rs"),
        // 43f648b3d: rule and recording commits run under the capture-intent
        // protection through `run_dvr_write`, on a moved Store handle.
        &[
            "collect_overview:store.settings_snapshot",
            "collect_overview:store.dvr_overview_rows",
            "collect_overview:store.list_dvr_rules",
            "collect_overview:store.list_dvr_attention",
            "collect_overview:store.list_dvr_attention",
            "overview:store.settings_snapshot",
            "configs:store.settings_snapshot",
            "status:store.list_dvr_recordings_in",
            "list_recordings:store.list_dvr_recordings",
            "capture_commit_protection:store.has_local_dvr_commit_authority",
            "create_recording:store.clone",
            "create_recording:store.insert_dvr_airing_with_event",
            "create_recording:store.get_dvr_recording_for_airing",
            "get_recording:store.get_dvr_recording",
            "recording_events:store.get_dvr_recording",
            "recording_events:store.list_dvr_events",
            "acknowledge_attention:store.acknowledge_dvr_attention",
            "attention:store.list_dvr_attention",
            "attention:store.list_dvr_attention",
            "attention:store.list_dvr_attention",
            "attention:store.list_dvr_attention",
            "attention:store.list_dvr_attention",
            "delete_recording:store.get_dvr_recording",
            "delete_recording:store.transition_dvr_recording_with_event",
            "delete_recording:store.request_dvr_stop_with_event",
            "delete_recording:store.transition_dvr_recording_with_event",
            "delete_recording:store.get_dvr_recording",
            "restore_recording:store.get_dvr_recording",
            "restore_recording:store.clone",
            "restore_recording:store.as_ref",
            "restore_recording:store.get_dvr_recording",
            "schedule:store.list_dvr_schedule_window",
            "list_rules:store.list_dvr_rules",
            "create_rule:store.list_dvr_rules",
            "update_rule:store.get_dvr_rule",
            "save_rule:store.has_local_dvr_commit_authority",
            "save_rule:store.clone",
            "save_rule:store.put_dvr_rule",
            "delete_rule:store.get_dvr_rule",
            "delete_rule:store.delete_dvr_rule",
            "reorder_rules:store.reorder_dvr_rules",
            "reorder_rules:store.list_dvr_rules",
            "list_reminders:store.list_dvr_reminders",
            "list_reminders:store.list_dvr_recordings_in",
            "create_reminder:store.list_dvr_reminders",
            "create_reminder:store.list_dvr_reminders",
            "create_reminder:store.put_dvr_reminder",
            "delete_reminder:store.delete_dvr_reminder",
            "ack_reminder:store.set_dvr_reminder_state",
        ],
    );
    assert_exact_store_inventory(
        include_str!("library_channels.rs"),
        &[
            "list:store.list_library_channels",
            "list:store.item_titles",
            "create:store.create_library_channel",
            "create:store.get_library_channel",
            "publish_subject:store.get_user",
            "update:store.update_library_channel",
            "delete_one:store.delete_library_channel",
            "favourite:store.set_library_channel_favourite",
            "rebuild:store.update_library_channel",
            "guide:store.item_titles",
            "start_session:store.item_titles",
            "cached_generation:store.read_library_channel_generation",
            "matching_catalogue:store.library_channel_catalog_snapshot",
            "build_channel_inner:store.read_library_channel_generation",
            "build_channel_inner:store.complete_library_channel_build_without_publication",
            "build_channel_inner:store.claim_library_channel_build",
            "build_channel_inner:store.renew_library_channel_build",
            "build_channel_inner:store.stage_library_channel_entries",
            "build_channel_inner:store.publish_library_channel_generation",
            "reconcile_once:store.prune_library_channel_state",
            "reconcile_once:store.list_library_channel_refresh_candidates",
            "reconcile_once:store.get_user",
            "visible_channel:store.get_library_channel",
            "editable_channel:store.get_library_channel",
            "require_runtime_enabled:store.get_setting",
            "validate_file:store.get_file",
            "record_build_failure:store.fail_library_channel_build",
        ],
    );

    let system = include_str!("system.rs");
    assert_catalogue_methods(
        &compact_handler(
            system,
            "pub async fn system_info",
            "pub async fn library_shape",
        ),
        &["list_libraries"],
    );
    assert_catalogue_methods(
        &compact_handler(
            system,
            "pub async fn library_shape",
            "async fn probe_storage",
        ),
        &["media_shape"],
    );
    let authority_only = [include_str!("auth.rs"), include_str!("watch.rs"), system]
        .join("\n")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>();
    for authority_call in [
        "state.store.get_user_by_username",
        "state.store.set_watched_tree",
        "state.store.settings_snapshot",
        "state.store.put_setting",
    ] {
        assert!(authority_only.contains(authority_call));
    }
}

fn test_dirs(base: &std::path::Path) -> crate::state::Dirs {
    crate::state::Dirs {
        artwork: base.join("artwork"),
        transcode: base.join("transcode"),
        cache: base.join("cache"),
        subs: base.join("subs"),
        runtime_cache: base.join("runtime"),
        renditions: base.join("renditions"),
    }
}

#[tokio::test]
async fn macos_processing_choice_persists_without_runtime_readiness() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    for enabled in [false, true, false, true] {
        let (status, body) = call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                serde_json::json!({"macos_video_processing_enabled": enabled}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["macos_video_processing_enabled"], enabled);
        assert_eq!(state.transcode.macos_video_processing_enabled(), enabled);
        assert_eq!(
            state
                .store
                .get_setting(plurx_core::store::keys::MACOS_VIDEO_PROCESSING_ENABLED)
                .await
                .expect("Mac processing regression fixture or settings lookup")
                .as_deref(),
            Some(if enabled { "1" } else { "0" })
        );
        let (_, readiness) = call(&app, get("/api/v1/developer/readiness", Some(&admin))).await;
        let item = readiness["items"]
            .as_array()
            .expect("Mac processing regression fixture or settings lookup")
            .iter()
            .find(|item| item["id"] == "macos_video_processing")
            .expect("Mac processing regression fixture or settings lookup");
        assert_eq!(item["enabled"], enabled);
        let qualification = item["requirements"]
            .as_array()
            .expect("readiness requirements")
            .iter()
            .find(|requirement| requirement["id"] == "delivery_qualification")
            .expect("delivery qualification requirement");
        assert_eq!(qualification["status"], "unobservable");
    }
    // Reload durable choice independently of observation state.
    state.transcode.set_macos_video_processing_enabled(false);
    state.transcode.publish_macos_video_processing().await;
    assert!(state.transcode.macos_video_processing_enabled());
}

#[tokio::test]
async fn macos_processing_reprobe_requires_admin_and_preserves_saved_choice() {
    let (app, state) = test_app_with_state();
    let (status, _) = call(
        &app,
        post(
            "/api/v1/developer/macos-video-processing/reprobe",
            None,
            serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let admin = setup_admin(&app).await;
    state
        .transcode
        .apply_macos_video_processing_setting(true)
        .await
        .expect("Mac processing regression fixture or settings lookup");
    // Settle through the real cancellation branch; no hardware child runs.
    state.shutdown.cancel();
    let (status, body) = call(
        &app,
        post(
            "/api/v1/developer/macos-video-processing/reprobe",
            Some(&admin),
            serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["accepted"], true);
    state.transcode.reprobe_macos_video(&state.shutdown).await;
    assert!(state.transcode.macos_video_processing_enabled());
    assert_eq!(
        state
            .store
            .get_setting(plurx_core::store::keys::MACOS_VIDEO_PROCESSING_ENABLED)
            .await
            .expect("Mac processing regression fixture or settings lookup")
            .as_deref(),
        Some("1")
    );
}

#[test]
fn local_https_route_matrix_is_exact_for_learner_and_maintenance() {
    for method in [Method::GET, Method::PUT] {
        assert!(learner_route_eligible(&method, https_admin::PATH));
        assert!(maintenance_route_eligible(&method, https_admin::PATH));
    }
    assert!(learner_route_eligible(
        &Method::GET,
        https_admin::CERTIFICATE_PATH
    ));
    assert!(maintenance_route_eligible(
        &Method::GET,
        https_admin::CERTIFICATE_PATH
    ));
    for (method, path) in [
        (Method::POST, https_admin::PATH),
        (Method::DELETE, https_admin::PATH),
        (Method::PATCH, https_admin::PATH),
        (Method::HEAD, https_admin::PATH),
        (Method::PUT, https_admin::CERTIFICATE_PATH),
        (Method::HEAD, https_admin::CERTIFICATE_PATH),
        (Method::GET, "/api/v1/system/https/other"),
        (Method::PUT, "/api/v1/system/https/"),
        (Method::GET, "/api/v1/system/https-other"),
    ] {
        assert!(!learner_route_eligible(&method, path), "{method} {path}");
        assert!(
            !maintenance_route_eligible(&method, path),
            "{method} {path}"
        );
    }
}

fn local_https_state(root: &std::path::Path, enabled: bool) -> AppState {
    let mut state = test_state_without_router();
    let mut config = plurx_core::config::Config::default();
    config.storage.data_dir = root.to_path_buf();
    config.server.https.enabled = enabled;
    config
        .resolve_https(Default::default())
        .expect("local intent");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    let identity = crate::https::Identity::load(&config.server.https, root, now, true)
        .expect("identity")
        .map(Arc::new);
    state.https = Some(Arc::new(
        crate::https::Control::new(state.node_id.clone(), config, identity).expect("control"),
    ));
    state
}

#[tokio::test]
async fn local_https_api_requires_admin_and_guards_node_revision_and_input() {
    let root = crate::test_tempdir().expect("tempdir");
    let state = local_https_state(root.path(), false);
    let app = router(state.clone());
    for path in [https_admin::PATH, https_admin::CERTIFICATE_PATH] {
        assert_eq!(
            call(&app, get(path, None)).await.0,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        call(&app, put(https_admin::PATH, None, json!({}))).await.0,
        StatusCode::UNAUTHORIZED
    );
    let admin = setup_admin(&app).await;
    let response = app
        .clone()
        .oneshot(get(https_admin::PATH, Some(&admin)))
        .await
        .expect("response");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let (status, before) = call(&app, get(https_admin::PATH, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(before["revision"], "0");
    let request = json!({"node_id":before["node_id"],"revision":before["revision"],"desired":before["desired"]});
    for (field, value, code) in [
        ("node_id", json!("another-node"), "https_node_conflict"),
        ("revision", json!("1"), "https_revision_conflict"),
    ] {
        let mut wrong = request.clone();
        wrong[field] = value;
        let (status, body) = call(&app, put(https_admin::PATH, Some(&admin), wrong)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["code"], code);
    }
    for body in [
        json!({"PRIVATE-PEM-MARKER":true}),
        json!({"node_id":"x","revision":{"PRIVATE-PEM-MARKER":true},"desired":{}}),
    ] {
        let (status, body) = call(&app, put(https_admin::PATH, Some(&admin), body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!body.to_string().contains("PRIVATE-PEM-MARKER"));
    }
    let (status, body) = call(
        &app,
        put(
            https_admin::PATH,
            Some(&admin),
            json!({"padding":"PRIVATE-PEM-MARKER".repeat(2000)}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(!body.to_string().contains("PRIVATE-PEM-MARKER"));
    let mut invalid = request.clone();
    invalid["desired"]["port"] = json!(0);
    assert_eq!(
        call(&app, put(https_admin::PATH, Some(&admin), invalid))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let mut enable = request.clone();
    enable["desired"]["enabled"] = json!(true);
    let ((a, one), (b, two)) = tokio::join!(
        call(&app, put(https_admin::PATH, Some(&admin), enable.clone())),
        call(&app, put(https_admin::PATH, Some(&admin), enable))
    );
    assert!(
        (a == StatusCode::OK && b == StatusCode::CONFLICT)
            || (b == StatusCode::OK && a == StatusCode::CONFLICT),
        "{a} {one} / {b} {two}"
    );
    let (_, after) = call(&app, get(https_admin::PATH, Some(&admin))).await;
    assert_eq!(after["revision"], "1");
    assert_eq!(after["active"]["enabled"], false);
    assert_eq!(after["desired"]["enabled"], true);
    assert_eq!(after["restart_required"], true);
    assert!(!root.path().join("https").exists());
    assert_eq!(
        call(&app, get(https_admin::CERTIFICATE_PATH, Some(&admin)))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        state
            .store
            .get_setting("https")
            .await
            .expect("no Store setting"),
        None
    );
}

#[tokio::test]
async fn local_https_certificate_exports_only_loaded_public_chain_even_after_disk_replacement() {
    use rustls::pki_types::pem::PemObject;
    use sha2::Digest;
    let root = crate::test_tempdir().expect("tempdir");
    let state = local_https_state(root.path(), true);
    let app = router(state);
    let admin = setup_admin(&app).await;
    let (_, snapshot) = call(&app, get(https_admin::PATH, Some(&admin))).await;
    let source = root
        .path()
        .join("https")
        .join(crate::https::MANAGED_IDENTITY_FILE);
    std::fs::write(source, "invalid replacement PRIVATE-PEM-MARKER")
        .expect("replace source after startup");
    let response = app
        .clone()
        .oneshot(get(https_admin::CERTIFICATE_PATH, Some(&admin)))
        .await
        .expect("download");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/x-pem-file"
    );
    assert!(response.headers()[header::CONTENT_DISPOSITION]
        .to_str()
        .expect("attachment")
        .starts_with("attachment;"));
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let text = std::str::from_utf8(&bytes).expect("PEM");
    assert!(!text.contains("PRIVATE") && !text.contains("invalid replacement"));
    let certificates = rustls::pki_types::CertificateDer::pem_slice_iter(&bytes)
        .collect::<Result<Vec<_>, _>>()
        .expect("public certificates");
    assert_eq!(certificates.len(), 1);
    assert_eq!(
        hex::encode(sha2::Sha256::digest(&certificates[0])),
        snapshot["certificate"]["sha256"]
    );
    let (_, again) = call(&app, get(https_admin::PATH, Some(&admin))).await;
    assert_eq!(again["certificate"], snapshot["certificate"]);
    let mut desired = snapshot["desired"].clone();
    desired["enabled"] = json!(false);
    let (status,disabled)=call(&app,put(https_admin::PATH,Some(&admin),json!({"node_id":snapshot["node_id"],"revision":snapshot["revision"],"desired":desired}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(disabled["saved"]["enabled"], false);
    assert_eq!(disabled["desired"]["enabled"], false);
    assert_eq!(disabled["active"]["enabled"], true);
    assert_eq!(disabled["restart_required"], true);
    assert_eq!(disabled["certificate"], snapshot["certificate"]);
    desired["enabled"] = json!(true);
    assert_eq!(call(&app,put(https_admin::PATH,Some(&admin),json!({"node_id":disabled["node_id"],"revision":disabled["revision"],"desired":desired}))).await.0,StatusCode::BAD_REQUEST);
    let (_, after) = call(&app, get(https_admin::PATH, Some(&admin))).await;
    assert_eq!(after["revision"], disabled["revision"]);
    assert_eq!(after["certificate"], snapshot["certificate"]);
}

#[test]
fn discovery_policy_route_is_exact_for_every_admission_projection() {
    for role in [
        None,
        Some(LocalServingRole::Learner),
        Some(LocalServingRole::Fenced),
    ] {
        assert!(capacity_role_refusal(role, &Method::GET, crate::discovery::PATH).is_none());
        assert!(capacity_role_refusal(role, &Method::POST, crate::discovery::PATH).is_some());
        assert!(
            capacity_role_refusal(role, &Method::GET, "/api/v1/server/discovery/extra").is_some()
        );
        assert!(capacity_role_refusal(role, &Method::GET, "/api/v1/settings").is_some());
    }
    assert!(learner_route_eligible(&Method::GET, crate::discovery::PATH));
    assert!(maintenance_route_eligible(
        &Method::GET,
        crate::discovery::PATH
    ));
    assert!(!maintenance_route_eligible(
        &Method::POST,
        crate::discovery::PATH
    ));
}

#[tokio::test]
async fn discovery_route_survives_learner_and_maintenance_admission() {
    // The real handler's state is standalone. Inject only admission facts,
    // proving both production gates admit this exact Store-free public route.
    let app = router(test_state_without_router());
    for (role, maintenance) in [
        (LocalServingRole::Unclustered, false),
        (LocalServingRole::Learner, false),
        (LocalServingRole::Fenced, false),
        (LocalServingRole::Voter, true),
    ] {
        let admitted = app.clone().layer(axum::middleware::from_fn(
            move |request: Request<Body>, next: Next| async move {
                if let Some(response) = capacity_maintenance_refusal(
                    maintenance,
                    request.method(),
                    request.uri().path(),
                ) {
                    return response;
                }
                if let Some(response) =
                    capacity_role_refusal(Some(role), request.method(), request.uri().path())
                {
                    return response;
                }
                next.run(request).await
            },
        ));
        let response = admitted
            .clone()
            .oneshot(get(crate::discovery::PATH, None))
            .await
            .expect("route");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[axum::http::header::CACHE_CONTROL],
            "no-store"
        );
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).expect("bounded eligibility"),
            json!({"advertise":true})
        );
        if maintenance || role == LocalServingRole::Learner {
            assert_eq!(
                call(&admitted, get("/api/v1/settings", None)).await.0,
                StatusCode::SERVICE_UNAVAILABLE
            );
        }
    }
    for method in [Method::POST, Method::PUT, Method::DELETE] {
        assert!(!learner_route_eligible(&method, crate::discovery::PATH));
        assert!(!maintenance_route_eligible(&method, crate::discovery::PATH));
    }
    for path in [
        "/api/v1/server/discovery/extra",
        "/api/v1/server/discovery-other",
    ] {
        assert!(!learner_route_eligible(&Method::GET, path));
        assert!(!maintenance_route_eligible(&Method::GET, path));
    }
}

#[tokio::test]
async fn local_https_admin_auth_survives_exact_learner_and_maintenance_admission() {
    let root = crate::test_tempdir().expect("tempdir");
    let state = local_https_state(root.path(), false);
    let app = router(state.clone());
    let admin = setup_admin(&app).await;
    assert_eq!(
        call(
            &app,
            post(
                "/api/v1/users",
                Some(&admin),
                json!({"username":"https-reader","password":"longenough"})
            )
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({"username":"https-reader","password":"longenough"}),
        ),
    )
    .await;
    let reader = login["token"].as_str().expect("reader token");
    // Inject facts at the same shared decision boundary as the production
    // gate. No second Hiqlite cluster or alternate authorization is used.
    for (role, maintenance) in [
        (LocalServingRole::Unclustered, false),
        (LocalServingRole::Learner, false),
        (LocalServingRole::Voter, true),
    ] {
        let admitted = app.clone().layer(axum::middleware::from_fn(
            move |request: Request<Body>, next: Next| async move {
                if let Some(response) = capacity_maintenance_refusal(
                    maintenance,
                    request.method(),
                    request.uri().path(),
                ) {
                    return response;
                }
                if let Some(response) =
                    capacity_role_refusal(Some(role), request.method(), request.uri().path())
                {
                    return response;
                }
                next.run(request).await
            },
        ));
        for path in [https_admin::PATH, https_admin::CERTIFICATE_PATH] {
            assert_eq!(
                call(&admitted, get(path, None)).await.0,
                StatusCode::UNAUTHORIZED
            );
            assert_eq!(
                call(&admitted, get(path, Some(reader))).await.0,
                StatusCode::FORBIDDEN
            );
            let expected = if path == https_admin::PATH {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            };
            assert_eq!(call(&admitted, get(path, Some(&admin))).await.0, expected);
        }
        let (_, snapshot) = call(&admitted, get(https_admin::PATH, Some(&admin))).await;
        let request = json!({"node_id":snapshot["node_id"],"revision":snapshot["revision"],"desired":snapshot["desired"]});
        assert_eq!(
            call(&admitted, put(https_admin::PATH, None, request.clone()))
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(
                &admitted,
                put(https_admin::PATH, Some(reader), request.clone())
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(&admitted, put(https_admin::PATH, Some(&admin), request))
                .await
                .0,
            StatusCode::OK
        );
        if maintenance || matches!(role, LocalServingRole::Learner) {
            assert_eq!(
                call(&admitted, get("/api/v1/settings", Some(&admin)))
                    .await
                    .0,
                StatusCode::SERVICE_UNAVAILABLE
            );
        }
    }
    // The exception grants nothing to fenced/unknown nodes.
    for role in [Some(LocalServingRole::Fenced), None] {
        let response =
            capacity_role_refusal(role, &Method::GET, https_admin::PATH).expect("fenced");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[header::RETRY_AFTER], "1");
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        assert_eq!(body.as_ref(), NODE_REMOVAL_FENCED_JSON.as_bytes());
    }
}

fn test_app() -> Router {
    test_app_with_state().0
}

#[tokio::test]
async fn subtitle_provider_settings_are_admin_only_and_never_return_secrets() {
    let app = test_app();
    assert_eq!(
        call(&app, get("/api/v1/subtitle-provider", None)).await.0,
        StatusCode::UNAUTHORIZED
    );
    let admin = setup_admin(&app).await;
    let (status, initial) = call(&app, get("/api/v1/subtitle-provider", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(initial["configured"], false);
    assert_eq!(initial["automatic"], false);
    assert_eq!(
        call(
            &app,
            put(
                "/api/v1/subtitle-provider",
                Some(&admin),
                json!({"automatic":true})
            )
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    let (status,saved)=call(&app,put("/api/v1/subtitle-provider",Some(&admin),json!({"api_key":"fixture-api-key","username":"fixture-user","password":"fixture-password","languages":["en","fr"],"automatic":false}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["configured"], true);
    assert_eq!(saved["password_configured"], true);
    assert!(!saved.to_string().contains("fixture-api-key"));
    assert!(!saved.to_string().contains("fixture-password"));
    assert_eq!(
        call(
            &app,
            put(
                "/api/v1/subtitle-provider",
                Some(&admin),
                json!({"api_key":"","languages":["en&query=other"]})
            )
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(&app, get("/api/v1/subtitle-provider", Some(&admin)))
            .await
            .1["configured"],
        true,
        "invalid updates are atomic"
    );
    call(
        &app,
        put(
            "/api/v1/subtitle-provider",
            Some(&admin),
            json!({"api_key":"","password":"","automatic":false}),
        ),
    )
    .await;
    let (status, disabled) = call(
        &app,
        get("/api/v1/files/1/subtitles/search?language=en", Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(disabled["code"], "subtitle_provider_disabled");
}

/// The same app, plus the state behind it — for tests that have to put the
/// server into a condition a request cannot create, like a pre-transcode
/// pass already running.
pub(super) fn test_app_with_state() -> (Router, AppState) {
    let state = test_state_without_router();
    (router(state.clone()), state)
}

pub(super) fn test_state_without_router() -> AppState {
    let store = SqliteStore::open_in_memory().expect("store");
    test_state_with_store(Arc::new(store), "test-node".into())
}

pub(super) fn test_state_with_store(
    store: Arc<dyn plurx_core::store::Store>,
    node_id: String,
) -> AppState {
    let base = crate::test_temp_path(format!("plurx-test-{}", uuid::Uuid::new_v4()));
    crate::test_state::new(
        "test".into(),
        store,
        test_dirs(&base),
        node_id,
        Default::default(),
        Default::default(),
        Arc::new(crate::logbuf::LogBuffer::new(64)),
    )
}

// HTTP scan fixtures run the production durable consumer independently.
// Aborting the owner at fixture teardown prevents a leaked polling loop.
struct ScanWorker(tokio::task::JoinHandle<()>);
impl Drop for ScanWorker {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn scan_worker(state: &AppState) -> ScanWorker {
    ScanWorker(tokio::spawn(
        state
            .jobs
            .clone()
            .background_work_loop(state.transcode.clone()),
    ))
}

async fn call(app: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let resp = app.clone().oneshot(req).await.expect("response");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

async fn call_text(app: &Router, req: Request<Body>) -> (StatusCode, String) {
    let resp = app.clone().oneshot(req).await.expect("response");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    (
        status,
        String::from_utf8(bytes.to_vec()).expect("UTF-8 body"),
    )
}

fn get(uri: &str, token: Option<&str>) -> Request<Body> {
    let mut b = Request::builder().uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    b.body(Body::empty()).expect("req")
}

#[tokio::test]
async fn readiness_clock_guard_requires_two_positive_rounds_and_preserves_unknown() {
    use plurx_core::cluster::clock::PeerClockOffset;
    let (app, state) = test_app_with_state();
    state.cluster.test_fence().validation_set_ready(true).await;
    let clock = state.cluster.test_membership().clock_guard();
    let publish = |offset_us| {
        let ticket = clock.roster(&["peer".to_owned()]);
        assert!(clock.publish(
            ticket,
            std::collections::BTreeMap::from([(
                "peer".to_owned(),
                PeerClockOffset::Bounded {
                    offset_us,
                    uncertainty_us: 1_000,
                    observed_at: std::time::Instant::now(),
                },
            )]),
        ));
    };
    assert!(evaluate_readiness(&state).await.ready, "standalone NoPeers");
    publish(2_500_000);
    publish(2_500_000);
    assert!(
        evaluate_readiness(&state).await.ready
            && cluster_operations::operations_readiness(&state).ready,
        "an unbounded clock is advisory while the guard is not enforced"
    );
    assert_eq!(
        call_text(&app, get("/readyz", None)).await.0,
        StatusCode::OK
    );
    clock.set_enforced(true);
    publish(0);
    publish(2_500_000);
    for _ in 0..3 {
        assert!(
            evaluate_readiness(&state).await.ready,
            "reads are not rounds"
        );
    }
    publish(2_500_000);
    assert_eq!(
        evaluate_readiness(&state).await.reason,
        Some(ReadinessFailure::ClockUnbounded)
    );
    assert_eq!(
        cluster_operations::operations_readiness(&state).reason,
        Some(ReadinessFailure::ClockUnbounded),
        "the Store-free operations projection uses the same consequence"
    );
    assert_eq!(
        call_text(&app, get("/readyz", None)).await,
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "clock unbounded\n".to_owned()
        )
    );
    assert_eq!(
        call_text(&app, get("/healthz", None)).await.0,
        StatusCode::OK
    );
    state.cluster.test_fence().validation_set_ready(false).await;
    assert_eq!(
        evaluate_readiness(&state).await.reason,
        Some(ReadinessFailure::QuorumUnavailable),
        "the existing quorum failure keeps precedence"
    );
    assert_eq!(
        cluster_operations::operations_readiness(&state).reason,
        Some(ReadinessFailure::QuorumUnavailable)
    );
    state.cluster.test_fence().validation_set_ready(true).await;
    clock.roster_failed();
    assert!(
        evaluate_readiness(&state).await.ready,
        "Unknown is not positive violation"
    );
    publish(2_500_000);
    assert!(
        evaluate_readiness(&state).await.ready,
        "failed round reset the streak"
    );
    publish(0);
    assert!(
        evaluate_readiness(&state).await.ready,
        "healthy round resets the streak"
    );
    clock.roster(&["replacement".to_owned()]);
    assert!(
        evaluate_readiness(&state).await.ready,
        "new peer remains Unknown"
    );
}

#[tokio::test]
async fn quorum_loss_keeps_liveness_but_fences_readiness_and_mutable_media() {
    let (app, state) = test_app_with_state();
    state.cluster.test_fence().validation_set_ready(false).await;

    assert_eq!(
        evaluate_readiness(&state).await,
        ReadinessEvaluation {
            ready: false,
            reason: Some(ReadinessFailure::QuorumUnavailable),
        }
    );

    let (status, body) = call_text(&app, get("/healthz", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "ok\n");

    let (status, body) = call_text(&app, get("/readyz", None)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body, "quorum unavailable\n");

    // Every route here is a client-facing GET behind
    // `mutable_media_serving_gate`, which is what produces the envelope and
    // the `Retry-After` asserted below. The internal Live TV snapshot is
    // NOT one of these -- it is on the outer router, which carries no such
    // gate -- and it had been sitting in this list as a GET, answering 405
    // from the router's method table before any fence was consulted. That
    // looked like coverage and was not; its real fence is asserted on its
    // own below.
    for path in [
        "/api/v1/hls/probe/status",
        "/api/v1/files/7/decision",
        "/api/v1/files/7/offline-options",
        "/api/v1/files/7/stream.mp4",
        "/api/v1/files/7/direct",
        "/api/v1/files/7/download",
        "/api/v1/files/7/content",
        "/api/v1/offline/media/capability/0.ts",
        "/api/v1/publication/capability/chapter.xhtml",
        "/api/v1/files/7/subs/0",
        "/api/v1/images/poster.jpg",
        "/api/v1/items/7/photo",
        "/library/parts/7/0/movie.mkv",
        "/library/metadata/7/thumb",
        "/photo/:/transcode",
        "/api/v1/live-tv/channels",
        "/api/v1/live-tv/guide",
    ] {
        let response = app
            .clone()
            .oneshot(get(path, None))
            .await
            .expect("fenced response");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(
            response.headers().get(header::RETRY_AFTER),
            Some(&HeaderValue::from_static("1")),
            "{path}"
        );
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        let body: Value = serde_json::from_slice(&body).expect("JSON body");
        assert_eq!(body["code"], "serving_fenced", "{path}");
        assert!(body.get("retry_nodes").is_none(), "{path}");
    }

    // The owner's internal snapshot, asked with the verb it accepts and
    // with no credential at all. A fenced owner must not reach
    // configuration, its own network, or FFmpeg under any authentication
    // shape, so the fence is ahead of the signature check -- which is
    // exactly what a 503 rather than a 401 proves here. It carries no
    // envelope and no `Retry-After`: peers read the status, and the
    // deliberate cost of fencing this early is that there is nothing yet
    // to sign a body with.
    let response = app
        .clone()
        .oneshot(post(crate::live_tv::SNAPSHOT_PATH, None, json!({})))
        .await
        .expect("fenced internal snapshot response");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers().get(header::RETRY_AFTER), None);
    assert!(response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes()
        .is_empty());
}

fn post(uri: &str, token: Option<&str>, body: Value) -> Request<Body> {
    let mut b = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    b.body(Body::from(body.to_string())).expect("req")
}

async fn setup_admin(app: &Router) -> String {
    let (status, body) = call(
        app,
        post(
            "/api/v1/setup",
            None,
            json!({ "username": "paul", "password": "supersecret" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "setup failed: {body}");
    body["token"].as_str().expect("token").to_owned()
}

/// A person's watchlist and favorites: per item flags, the list read, and a
/// finished movie leaving the watchlist without anyone deleting it.
#[tokio::test]
async fn a_watchlist_and_favorites_belong_to_the_reader_and_a_finished_movie_leaves_the_watchlist()
{
    let state = test_state_without_router();
    let app = router(state.clone());
    let seed = seed_content(&state).await;
    let token = setup_admin(&app).await;
    let annotations = |id: i64| format!("/api/v1/items/{id}/annotations");

    let (status, empty) = call(&app, get(&annotations(seed.movie), Some(&token))).await;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(
        empty,
        json!({"ratings": [], "watchlist": false, "favorite": false})
    );

    for uri in [
        format!("/api/v1/items/{}/watchlist", seed.movie),
        format!("/api/v1/items/{}/watchlist", seed.show),
        format!("/api/v1/items/{}/favorite", seed.show),
    ] {
        let (status, body) = call(&app, put(&uri, Some(&token), json!({}))).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{uri}: {body}");
    }
    let (status, _) = call(
        &app,
        put(
            &format!("/api/v1/items/{}/favorite", seed.ep),
            Some(&token),
            json!({}),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "an episode is not listable"
    );
    assert_eq!(
        call(
            &app,
            put(
                &format!("/api/v1/items/{}/favorite", 9_999_999),
                Some(&token),
                json!({})
            )
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );

    let (_, flags) = call(&app, get(&annotations(seed.show), Some(&token))).await;
    assert_eq!(
        (flags["watchlist"].clone(), flags["favorite"].clone()),
        (json!(true), json!(true))
    );
    let ids = |body: &Value| -> Vec<i64> {
        body["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|i| i["id"].as_i64().expect("id"))
            .collect()
    };
    let (status, watchlist) = call(&app, get("/api/v1/lists/watchlist", Some(&token))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids(&watchlist), vec![seed.show, seed.movie], "newest first");
    let (_, favorites) = call(&app, get("/api/v1/lists/favorites", Some(&token))).await;
    assert_eq!(ids(&favorites), vec![seed.show]);
    assert_eq!(
        call(&app, get("/api/v1/lists/wishlist", Some(&token)))
            .await
            .0,
        StatusCode::NOT_FOUND
    );

    // Another person sees none of it.
    let other = state
        .store
        .create_user("household", "hash", false)
        .await
        .expect("user");
    let other_token = "household-reader-token".to_owned();
    state
        .store
        .create_token(&plurx_core::auth::hash_token(&other_token), other.id, None)
        .await
        .expect("token");
    let (_, theirs) = call(&app, get("/api/v1/lists/watchlist", Some(&other_token))).await;
    assert!(ids(&theirs).is_empty());

    // Finishing the movie takes it off the watchlist, without a delete.
    let (status, _) = call(
        &app,
        post(
            &format!("/api/v1/items/{}/scrobble", seed.movie),
            Some(&token),
            json!({}),
        ),
    )
    .await;
    assert!(status.is_success(), "{status}");
    let (_, watchlist) = call(&app, get("/api/v1/lists/watchlist", Some(&token))).await;
    assert_eq!(ids(&watchlist), vec![seed.show]);
    let (_, movie) = call(&app, get(&annotations(seed.movie), Some(&token))).await;
    assert_eq!(movie["watchlist"], false);

    let (status, _) = call(
        &app,
        delete(
            &format!("/api/v1/items/{}/favorite", seed.show),
            Some(&token),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, favorites) = call(&app, get("/api/v1/lists/favorite", Some(&token))).await;
    assert!(ids(&favorites).is_empty());
}

/// Scores come from TMDB and OMDb once, are stored, and are served from the
/// store on the next read; without provider keys there are none.
#[tokio::test]
async fn item_scores_are_fetched_once_from_tmdb_and_omdb_then_served_from_the_store() {
    use axum::routing::get as route_get;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let tmdb_calls = Arc::clone(&calls);
    let omdb_calls = Arc::clone(&calls);
    let providers = axum::Router::new()
        .route(
            "/movie/{id}",
            route_get(move || {
                tmdb_calls.fetch_add(1, Ordering::SeqCst);
                async { axum::Json(json!({"vote_average": 7.8, "vote_count": 3900, "imdb_id": "tt0000042"})) }
            }),
        )
        .route(
            "/omdb",
            route_get(move || {
                omdb_calls.fetch_add(1, Ordering::SeqCst);
                async {
                    axum::Json(json!({"Response": "True", "imdbRating": "8.1", "imdbVotes": "214,000",
                        "Metascore": "81", "Ratings": [{"Source": "Rotten Tomatoes", "Value": "94%"}]}))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    tokio::spawn(async move {
        let _ = axum::serve(listener, providers).await;
    });

    let mut state = test_state_without_router();
    state.provider_endpoints =
        crate::http::annotations::ProviderEndpoints::at(&base, &format!("{base}/omdb"));
    let app = router(state.clone());
    let seed = seed_content(&state).await;
    let token = setup_admin(&app).await;
    state
        .store
        .apply_metadata(
            seed.movie,
            &plurx_core::domain::MetadataPatch {
                tmdb_id: Some(42),
                ..Default::default()
            },
        )
        .await
        .expect("tmdb id");
    let uri = format!("/api/v1/items/{}/annotations", seed.movie);

    let (_, unkeyed) = call(&app, get(&uri, Some(&token))).await;
    assert_eq!(unkeyed["ratings"], json!([]), "no provider keys, no scores");
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    for (key, value) in [
        (plurx_core::store::keys::TMDB_API_KEY, "tmdb-key"),
        (plurx_core::store::keys::OMDB_API_KEY, "omdb-key"),
    ] {
        state.store.put_setting(key, value).await.expect("key");
    }
    let expected = json!([
        {"source": "imdb", "value": 8.1, "scale": 10, "votes": 214000},
        {"source": "rotten_tomatoes", "value": 94.0, "scale": 100},
        {"source": "metacritic", "value": 81.0, "scale": 100},
        {"source": "tmdb", "value": 78.0, "scale": 100, "votes": 3900}
    ]);
    let (status, fetched) = call(&app, get(&uri, Some(&token))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["ratings"], expected);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "one TMDB and one OMDb request"
    );

    let (_, stored) = call(&app, get(&uri, Some(&token))).await;
    assert_eq!(stored["ratings"], expected);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "the second read is the store's"
    );

    let (_, episode) = call(
        &app,
        get(
            &format!("/api/v1/items/{}/annotations", seed.ep),
            Some(&token),
        ),
    )
    .await;
    assert_eq!(episode["ratings"], json!([]), "episodes carry no scores");
}

#[tokio::test]
async fn local_classification_refresh_preserves_corrections_and_discards_old_identity_keywords() {
    use plurx_core::{metadata::classification, store::classification::Record};
    let (_, state) = test_state();
    let classification = crate::library_search::ClassificationDeps {
        store: std::sync::Arc::clone(&state.store),
        jobs: std::sync::Arc::clone(&state.jobs),
    };
    let seed = seed_content(&state).await;
    state
        .store
        .apply_metadata(
            seed.movie,
            &plurx_core::domain::MetadataPatch {
                tmdb_id: Some(1),
                overview: Some("A filmed stand-up special".into()),
                ..Default::default()
            },
        )
        .await
        .expect("source");
    let entry = state
        .store
        .classification_page(0, 1)
        .await
        .expect("page")
        .remove(0);
    let mut labels = classification::classify(
        &entry.input().expect("input").metadata(),
        vec!["space exploration".into()],
    );
    labels.provider_checked_at = crate::media_sessions::unix_ms() / 1000;
    let record = Record {
        source_json: entry.source_json,
        classification: labels,
        revision: 0,
        overrides: classification::Overrides {
            include: vec!["topic:music".into()],
            exclude: vec!["topic:space".into()],
        },
    };
    assert!(state
        .store
        .write_classification(seed.movie, &record)
        .await
        .expect("initial"));
    state
        .store
        .apply_metadata(
            seed.movie,
            &plurx_core::domain::MetadataPatch {
                tmdb_id: Some(2),
                ..Default::default()
            },
        )
        .await
        .expect("identity correction");
    crate::library_search::classify_page(&classification, &mut 0)
        .await
        .expect("automatic local classification");
    let record = state
        .store
        .classification_page(0, 1)
        .await
        .expect("classified")
        .remove(0)
        .record
        .expect("record");
    assert_eq!(record.revision, 2);
    assert!(record.classification.keywords.is_empty());
    assert_eq!(record.classification.provider_checked_at, 0);
    assert!(record
        .classification
        .labels
        .iter()
        .any(|l| l.dimension == "format" && l.value == "stand-up"));
    assert_eq!(record.overrides.include, vec!["topic:music"]);
    assert_eq!(record.overrides.exclude, vec!["topic:space"]);
    for overview in ["Temporary edit", "A filmed stand-up special"] {
        state
            .store
            .apply_metadata(
                seed.movie,
                &plurx_core::domain::MetadataPatch {
                    overview: Some(overview.into()),
                    ..Default::default()
                },
            )
            .await
            .expect("edit and revert");
    }
    assert!(
        !state
            .store
            .classification_page(0, 1)
            .await
            .expect("invalidated")[0]
            .indexed
    );
    crate::library_search::classify_page(&classification, &mut 0)
        .await
        .expect("repair reverted source index");
    assert!(
        state
            .store
            .classification_page(0, 1)
            .await
            .expect("repaired")[0]
            .indexed
    );
    assert_eq!(
        state
            .store
            .search_items("topic:music", 10)
            .await
            .expect("restored manual label")
            .len(),
        1
    );
}

#[tokio::test]
async fn local_search_defaults_corrections_and_channel_preview_need_no_model() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    state
        .store
        .apply_metadata(
            seed.ep,
            &plurx_core::domain::MetadataPatch {
                overview: Some("A filmed stand-up special.".into()),
                genres: Some(vec!["Comedy".into()]),
                ..Default::default()
            },
        )
        .await
        .expect("metadata");
    let (status, settings) = call(&app, get("/api/v1/search/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(settings["semantic_enabled"], false);
    let (_, related) = call(&app, get("/api/v1/search/related?q=space", Some(&admin))).await;
    assert_eq!(related["results"], json!([]));
    let path = format!("/api/v1/items/{}/classification", seed.ep);
    assert_eq!(
        call(&app, get(&path, None)).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, _) = call(
        &app,
        put(
            &path,
            Some(&admin),
            json!({"expected_revision":0,"include":["topic:space"],"exclude":[]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, record) = call(&app, get(&path, Some(&admin))).await;
    assert_eq!(record["classification"]["revision"], 1);
    assert_eq!(record["pending"], false);
    let (status, _) = call(
        &app,
        put(
            &path,
            Some(&admin),
            json!({"expected_revision":0,"include":[],"exclude":[]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (_, search) = call(&app, get("/api/v1/search?q=standup", Some(&admin))).await;
    assert!(search["results"]
        .as_array()
        .expect("results")
        .iter()
        .any(|i| i["id"] == seed.ep));
    let recipe = plurx_core::library_channels::LibraryChannelRecipe {
        subject: Some("format:stand-up".into()),
        ..Default::default()
    };
    let (status, ack) = call(
        &app,
        post(
            "/api/v1/library-channels/subject-previews",
            Some(&admin),
            json!({"request_id":"local-rules-test","recipe":recipe}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{ack}");
    super::channel_subjects::turn(&state, &tokio_util::sync::CancellationToken::new())
        .await
        .expect("local match");
    let (_, preview) = call(
        &app,
        get(
            &format!(
                "/api/v1/library-channels/subject-previews/{}",
                ack["job_id"].as_str().expect("job")
            ),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(preview["complete"], true, "{preview}");
    assert_eq!(preview["matched"], 1, "{preview}");
    call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({"username":"viewer","password":"longenough"}),
        ),
    )
    .await;
    let (_, login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({"username":"viewer","password":"longenough"}),
        ),
    )
    .await;
    let viewer = login["token"].as_str().expect("token");
    assert_eq!(
        call(
            &app,
            put(
                &path,
                Some(viewer),
                json!({"expected_revision":1,"include":[],"exclude":[]})
            )
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            put(
                "/api/v1/search/settings",
                Some(viewer),
                json!({"semantic_enabled":true})
            )
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let (status, _) = call(
        &app,
        put(
            "/api/v1/search/settings",
            Some(&admin),
            json!({"semantic_enabled":true}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, settings) = call(&app, get("/api/v1/search/settings", Some(&admin))).await;
    assert_eq!(settings["semantic_enabled"], true);
    // Tests do not spawn the background model worker: opting in is durable,
    // and a not-yet-loaded model cannot interfere with title search.
    let (_, search) = call(&app, get("/api/v1/search?q=standup", Some(&admin))).await;
    assert!(!search["results"].as_array().expect("results").is_empty());
    let (status, _) = call(
        &app,
        put(
            "/api/v1/search/settings",
            Some(&admin),
            json!({"semantic_enabled":false}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn subject_saved_offline_replay_activation_empty_and_catalogue_recovery() {
    use plurx_core::channel_subjects::{JobQuery, JobWrite};
    let (app, state) = test_app_with_state();
    let token = setup_admin(&app).await;
    state
        .store
        .put_setting(super::channel_subjects::ENABLE_KEY, "false")
        .await
        .expect("pause");
    let recipe = serde_json::to_value(plurx_core::library_channels::LibraryChannelRecipe {
        subject: Some("Stand-up performances".into()),
        ..Default::default()
    })
    .expect("recipe");
    let body =
        json!({"request_id":"subject-create","name":"Stand-up","enabled":true,"recipe":recipe});
    let (status, created) = call(
        &app,
        post("/api/v1/library-channels", Some(&token), body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["channel"]["id"].as_str().expect("id");
    let (status, replay) = call(&app, post("/api/v1/library-channels", Some(&token), body)).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(created["channel"]["id"], replay["channel"]["id"]);
    let mut old_recipe = recipe.clone();
    old_recipe
        .as_object_mut()
        .expect("recipe")
        .remove("subject");
    let edit = json!({"expected_revision":1,"request_id":"old-editor","name":"Renamed","enabled":true,"recipe":old_recipe});
    let path = format!("/api/v1/library-channels/{id}");
    let (status, updated) = call(&app, put(&path, Some(&token), edit.clone())).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{updated}");
    assert_eq!(updated["channel"]["recipe"]["subject"], recipe["subject"]);
    let (status, replay) = call(&app, put(&path, Some(&token), edit)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{replay}");
    let (status,rebuilt)=call(&app,post(&format!("{path}/rebuild"),Some(&token),json!({"expected_revision":2,"request_id":"after-programme","activation":"next_programme"}))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{rebuilt}");
    let owner = created["channel"]["owner_user_id"].as_i64().expect("owner");
    let channel = state
        .store
        .get_library_channel(owner, false, id)
        .await
        .expect("read")
        .expect("channel");
    super::channel_subjects::request_channel(&state, &channel)
        .await
        .expect("reconcile reuse");
    let job = state
        .store
        .subject_job(JobQuery::Channel {
            owner,
            id: id.into(),
            revision: 3,
            now: crate::media_sessions::unix_ms(),
        })
        .await
        .expect("job read")
        .expect("durable intent");
    assert!(
        job.activate_next_programme,
        "reconciliation cannot change authored activation"
    );
    super::channel_subjects::turn(&state, &tokio_util::sync::CancellationToken::new())
        .await
        .expect("empty work");
    let (_, build) = call(&app, get(&format!("{path}/build"), Some(&token))).await;
    assert_eq!(build["matching"]["state"], "complete", "{build}");
    assert_eq!(build["state"], "failed", "empty build settles honestly");
    assert_eq!(build["error_code"], "channel_empty");
    let preview = json!({"request_id":"preview-retry","recipe":recipe});
    let (status, ack) = call(
        &app,
        post(
            "/api/v1/library-channels/subject-previews",
            Some(&token),
            preview.clone(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{ack}");
    let (_, again) = call(
        &app,
        post(
            "/api/v1/library-channels/subject-previews",
            Some(&token),
            preview,
        ),
    )
    .await;
    assert_eq!(ack["job_id"], again["job_id"]);
    super::channel_subjects::turn(&state, &tokio_util::sync::CancellationToken::new())
        .await
        .expect("preview empty work");
    let preview_path = format!(
        "/api/v1/library-channels/subject-previews/{}",
        ack["job_id"].as_str().expect("job")
    );
    let (_, empty) = call(&app, get(&preview_path, Some(&token))).await;
    assert_eq!(empty["complete"], true, "{empty}");
    seed_content(&state).await;
    let (_, changed) = call(&app, get(&preview_path, Some(&token))).await;
    assert_eq!(changed["state"], "superseded", "{changed}");
    assert_eq!(changed["complete"], false);
    assert_eq!(changed["rows"], json!([]));
    let mut clear_recipe = recipe.clone();
    clear_recipe["subject"] = Value::Null;
    clear_recipe["match_all_in_scope"] = json!(true);
    let clear = json!({"expected_revision":3,"request_id":"clear-subject","name":"Ordinary","enabled":false,"recipe":clear_recipe});
    let (status, cleared) = call(&app, put(&path, Some(&token), clear)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{cleared}");
    assert!(cleared["channel"]["recipe"]["subject"].is_null());
    assert!(!state
        .store
        .subject_write(JobWrite::Claim {
            id: job.id,
            claim: "stale-revision".into(),
            now: crate::media_sessions::unix_ms()
        })
        .await
        .expect("stale claim"));
}

#[tokio::test]
async fn library_channel_collection_routes_accept_rollout_spellings_with_same_guards() {
    // Constructing the complete application is part of the regression:
    // Axum rejects overlapping merged routes by panicking here.
    let app = test_app();
    let paths = ["/api/v1/library-channels", "/api/v1/library-channels/"];

    for path in paths {
        let response = app
            .clone()
            .oneshot(get(path, None))
            .await
            .expect("unauthenticated collection response");
        let (parts, _body) = response.into_parts();
        assert_eq!(parts.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(
            parts.headers.get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static("private, no-store")),
            "{path}"
        );
    }

    let token = setup_admin(&app).await;
    for path in paths {
        let response = app
            .clone()
            .oneshot(get(path, Some(&token)))
            .await
            .expect("authenticated collection response");
        let (parts, _body) = response.into_parts();
        assert_eq!(parts.status, StatusCode::OK, "{path}");
        assert_eq!(
            parts.headers.get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static("private, no-store")),
            "{path}"
        );

        let invalid = app
            .clone()
            .oneshot(post(path, Some(&token), json!({})))
            .await
            .expect("authenticated create response");
        let (parts, _body) = invalid.into_parts();
        assert_eq!(parts.status, StatusCode::UNPROCESSABLE_ENTITY, "{path}");
        assert_eq!(
            parts.headers.get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static("private, no-store")),
            "{path}"
        );

        let oversized = Request::builder()
            .method("POST")
            .uri(path)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(vec![b'x'; 64 * 1024 + 1]))
            .expect("oversized create request");
        let response = app
            .clone()
            .oneshot(oversized)
            .await
            .expect("oversized create response");
        let (parts, _body) = response.into_parts();
        assert_eq!(parts.status, StatusCode::PAYLOAD_TOO_LARGE, "{path}");
        assert_eq!(
            parts.headers.get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static("private, no-store")),
            "{path}"
        );
    }
}

/// Encoder capacity is settable, and the number the page saves is the
/// number admission reads.
///
/// Both keys were settings the admission path already read and no page
/// ever showed. Giving them a control is the easy half; the half that has
/// gone wrong before is the *reader*, so the round trip ends at
/// `TranscodeManager`, which is what actually refuses a start, rather than
/// at the DTO that reports it.
///
/// Zero is asserted on both keys, and it is a stored value rather than a
/// refused one on each. Both readers honour it, so the DTO reports it
/// rather than the default — a page that answered `2` for a node running
/// `0` would claim capacity that node will never admit — and the API
/// accepts it, because a control that cannot write back a value its own
/// page displays makes the whole card unsavable for the node that has one.
///
/// An earlier draft refused a zero software pool on the theory that
/// `try_admit_software` admits nothing against a budget of zero. It does
/// not: `SwPool::try_take` grants unconditionally while the pool is empty,
/// on purpose, so that a two-core box is not banned by its own budget.
#[tokio::test]
async fn encoder_capacity_is_settable_and_the_admission_path_reads_what_was_saved() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;

    let (_, before) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(
        before["transcode_max_hw_sessions"],
        crate::admission::DEFAULT_MAX_HW_SESSIONS as i64,
        "an untouched node reports the cap it is actually running"
    );
    assert_eq!(
        before["transcode_software_pool_threads"],
        crate::admission::software_budget() as i64
    );

    let (status, after) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "transcode_max_hw_sessions": 6,
                        "transcode_software_pool_threads": 12 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(after["transcode_max_hw_sessions"], 6);
    assert_eq!(after["transcode_software_pool_threads"], 12);
    assert_eq!(
        state.transcode.max_hw_sessions().await,
        6,
        "the admission path reads the saved cap, not a boot-time copy of it"
    );
    assert_eq!(state.transcode.software_budget().await, 12);
    assert_eq!(
        state.transcode.hardware_slots().await.1,
        6,
        "System's read-only pair reports the same cap the control writes"
    );

    // Zero survives the round trip on both keys, in both directions. The
    // reader honours it either way, so a DTO that answered the default
    // here would describe a node that does not exist, and an API that
    // refused it would leave the node that has one unable to save
    // anything else on the same card.
    for field in [
        "transcode_max_hw_sessions",
        "transcode_software_pool_threads",
    ] {
        let (status, off) = call(
            &app,
            put("/api/v1/settings", Some(&admin), json!({ field: 0 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{field}: {off}");
        assert_eq!(
            off[field], 0,
            "{field}: a deliberate zero must read back as zero, not as the default"
        );
    }
    assert_eq!(state.transcode.max_hw_sessions().await, 0);
    assert_eq!(state.transcode.software_budget().await, 0);

    for (field, value) in [
        ("transcode_max_hw_sessions", -1),
        ("transcode_max_hw_sessions", 1_025),
        ("transcode_software_pool_threads", -1),
        ("transcode_software_pool_threads", 1_025),
    ] {
        let (status, body) = call(
            &app,
            put("/api/v1/settings", Some(&admin), json!({ field: value })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{field}={value} was accepted: {body}"
        );
    }
    assert_eq!(
        state.transcode.max_hw_sessions().await,
        0,
        "a refused write leaves the running capacity alone"
    );
}

/// One parser owns the stored offline switch, at the two readers reachable
/// through HTTP.
///
/// Three copies of a negated `matches!` existed — the settings DTO, the
/// offline API boundary, and the background preparer — and none of them
/// trimmed or folded case, so a value written by hand or by an older
/// client could read as *enabled* at all three while saying `OFF`. That is
/// the defect #141 found in the subtitle overlay switch, in three more
/// files.
///
/// This test covers the first two. The preparer is not reachable from a
/// request, so it is pinned where it lives, by
/// `the_preparer_reads_the_stored_switch_the_way_every_other_reader_does`
/// in `offline.rs` — deliberately, and not as a matter of convenience: an
/// adversarial review found the first version of this change claiming all
/// three readers here while touching two, and the preparer's only existing
/// test stored lowercase `off`, which the old parser also read as
/// disabled. That reader could have been left behind entirely with the
/// suite green.
#[tokio::test]
async fn a_stored_offline_switch_reads_the_same_way_wherever_it_is_read() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;

    for (stored, expected) in [
        ("0", false),
        ("false", false),
        ("off", false),
        ("no", false),
        (" OFF ", false),
        ("True", true),
        ("1", true),
        ("on", true),
        ("", true),
    ] {
        state
            .store
            .put_setting(plurx_core::store::keys::OFFLINE_ENABLED, stored)
            .await
            .expect("store the switch");
        let (_, settings) = call(&app, get("/api/v1/settings", Some(&admin))).await;
        assert_eq!(
            settings["offline_enabled"], expected,
            "the settings page reads {stored:?} as {expected}"
        );
        // The offline API checks the switch before it looks at anything
        // else, so a file that does not exist still separates the two
        // answers: refused for the switch, or refused for the file.
        let (status, body) = call(&app, get("/api/v1/files/1/offline-options", Some(&admin))).await;
        let disabled_here =
            status == StatusCode::SERVICE_UNAVAILABLE && body["code"] == "offline_disabled";
        assert_eq!(
            !disabled_here, expected,
            "the offline API answers {stored:?} the same way the page renders it: {body}"
        );
    }
}

#[tokio::test]
async fn health_endpoints() {
    let app = test_app();
    let resp = app
        .clone()
        .oneshot(get("/healthz", None))
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = app.oneshot(get("/readyz", None)).await.expect("resp");
    assert_eq!(resp.status(), StatusCode::OK);
}

fn delete_req(uri: &str, token: Option<&str>) -> Request<Body> {
    let mut b = Request::builder().method("DELETE").uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    b.body(Body::empty()).expect("req")
}

// ---- scoped API keys (integration plan P1) --------------------------
//
// The security claim is the entire reason keys exist, so it is asserted
// here rather than trusted: a key can do what its scopes say and NOTHING
// else — above all it cannot read the settings blob, which holds the
// TMDB/Trakt secrets an admin token would hand over wholesale.

#[tokio::test]
async fn a_key_is_shown_once_and_never_again() {
    let app = test_app();
    let admin = setup_admin(&app).await;

    let (status, created) = call(
        &app,
        post(
            "/api/v1/keys",
            Some(&admin),
            json!({ "name": "monarr", "scopes": ["scan:trigger"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "create failed: {created}");
    let secret = created["key_secret"].as_str().expect("secret");
    assert!(secret.starts_with("plx_"), "secret = {secret}");

    let (status, listed) = call(&app, get("/api/v1/keys", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    let text = listed.to_string();
    assert!(
        !text.contains(secret),
        "the list handed the secret back — it must be unrecoverable: {text}"
    );
    assert!(
        !text.contains("key_hash"),
        "the stored hash has no business on a settings screen: {text}"
    );
    assert_eq!(listed[0]["name"], "monarr");
    assert_eq!(listed[0]["scopes"][0], "scan:trigger");
}

#[tokio::test]
async fn only_an_admin_manages_keys() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    // A key is not a user and must not be able to mint more keys —
    // otherwise the narrow credential is one request away from being a
    // wide one.
    let (_, created) = call(
        &app,
        post(
            "/api/v1/keys",
            Some(&admin),
            json!({ "name": "monarr", "scopes": ["scan:trigger"] }),
        ),
    )
    .await;
    let secret = created["key_secret"].as_str().expect("secret").to_owned();

    let (status, _) = call(&app, get("/api/v1/keys", Some(&secret))).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a key was accepted on a user route"
    );
    let (status, _) = call(
        &app,
        post(
            "/api/v1/keys",
            Some(&secret),
            json!({"name":"x","scopes":["scan:trigger"]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "a key minted another key");

    let (status, _) = call(&app, get("/api/v1/keys", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// The reason the whole concept exists. If this ever passes with a 200,
// handing Curator a key is handing it the TMDB and Trakt secrets.
#[tokio::test]
async fn a_key_cannot_read_the_settings_that_hold_every_secret() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let (_, created) = call(
        &app,
        post(
            "/api/v1/keys",
            Some(&admin),
            json!({ "name": "monarr", "scopes": ["scan:trigger", "status:read"] }),
        ),
    )
    .await;
    let secret = created["key_secret"].as_str().expect("secret").to_owned();

    for uri in ["/api/v1/settings", "/api/v1/users", "/api/v1/me"] {
        let (status, body) = call(&app, get(uri, Some(&secret))).await;
        assert!(
            status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN,
            "a scan key reached {uri} with {status}: {body}"
        );
    }
}

#[tokio::test]
async fn features_tell_every_signed_in_viewer_which_sections_to_list() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    assert_eq!(
        call(&app, get("/api/v1/features", None)).await.0,
        StatusCode::UNAUTHORIZED
    );
    call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({"username":"viewer","password":"longenough"}),
        ),
    )
    .await;
    let (_, login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({"username":"viewer","password":"longenough"}),
        ),
    )
    .await;
    let viewer = login["token"].as_str().expect("token").to_owned();
    // A viewer cannot read /settings, which is why this projection exists.
    assert_eq!(
        call(&app, get("/api/v1/settings", Some(&viewer))).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, off) = call(&app, get("/api/v1/features", Some(&viewer))).await;
    assert_eq!(status, StatusCode::OK, "{off}");
    assert_eq!(
        off,
        json!({"live_tv":false,"recordings":false,"shared_libraries":false,"library_channels":false})
    );
    let saved = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({"sharing_enabled":true,"library_channels_enabled":true}),
        ),
    )
    .await;
    assert_eq!(saved.0, StatusCode::OK, "{}", saved.1);
    let (_, on) = call(&app, get("/api/v1/features", Some(&viewer))).await;
    assert_eq!(on["shared_libraries"], true, "{on}");
    assert_eq!(on["library_channels"], true, "{on}");
    assert_eq!(on["live_tv"], false, "{on}");
    assert_eq!(on["recordings"], false, "{on}");
}

#[test]
fn features_read_each_switch_with_the_settings_parser() {
    use plurx_core::store::keys;
    let snapshot = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    assert_eq!(
        system::FeaturesDto::from_snapshot(&snapshot(&[]), "node-a"),
        system::FeaturesDto {
            live_tv: false,
            recordings: false,
            shared_libraries: false,
            library_channels: false,
        }
    );
    assert_eq!(
        system::FeaturesDto::from_snapshot(
            &snapshot(&[
                (keys::LIVE_TV_ENABLED, "1"),
                (keys::DVR_ENABLED, "true"),
                (keys::SHARING_ENABLED, "on"),
                (keys::LIBRARY_CHANNELS_ENABLED, "1"),
            ]),
            "node-a",
        ),
        system::FeaturesDto {
            live_tv: true,
            recordings: true,
            shared_libraries: true,
            library_channels: true,
        }
    );
    // Each switch moves only its own section.
    let dvr_only =
        system::FeaturesDto::from_snapshot(&snapshot(&[(keys::DVR_ENABLED, "1")]), "node-a");
    assert!(dvr_only.recordings && !dvr_only.live_tv);
    assert!(!dvr_only.shared_libraries && !dvr_only.library_channels);
}

#[tokio::test]
async fn keys_are_created_with_real_scopes_or_not_at_all() {
    let app = test_app();
    let admin = setup_admin(&app).await;

    // A typo'd scope would otherwise store fine and authorize nothing —
    // failing hours later, in another application, as a 403.
    let (status, body) = call(
        &app,
        post(
            "/api/v1/keys",
            Some(&admin),
            json!({ "name": "typo", "scopes": ["scan:triggr"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body.to_string().contains("scan:trigger"),
        "the error should name the valid scopes: {body}"
    );

    for bad in [
        json!({ "name": "", "scopes": ["scan:trigger"] }),
        json!({ "name": "no scopes", "scopes": [] }),
    ] {
        let (status, _) = call(&app, post("/api/v1/keys", Some(&admin), bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn revoking_a_key_stops_it() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let (_, created) = call(
        &app,
        post(
            "/api/v1/keys",
            Some(&admin),
            json!({ "name": "monarr", "scopes": ["scan:trigger"] }),
        ),
    )
    .await;
    let id = created["id"].as_i64().expect("id");

    let (status, _) = call(
        &app,
        delete_req(&format!("/api/v1/keys/{id}"), Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, listed) = call(&app, get("/api/v1/keys", Some(&admin))).await;
    assert_eq!(listed.as_array().expect("array").len(), 0);

    let (status, _) = call(
        &app,
        delete_req(&format!("/api/v1/keys/{id}"), Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "revoking twice should 404");
}

// ---- targeted scan endpoint (integration plan P3) -------------------

async fn scan_key(app: &Router, admin: &str, scopes: Value) -> String {
    let (status, created) = call(
        app,
        post(
            "/api/v1/keys",
            Some(admin),
            json!({ "name": "monarr", "scopes": scopes }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "key create: {created}");
    created["key_secret"].as_str().expect("secret").to_owned()
}

/// The route exists for machines. A user token opening it would mean the
/// scoped key bought nothing — you could still just hand over an admin
/// token and be done.
#[tokio::test]
async fn the_scan_route_takes_a_key_and_only_a_key() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let body = json!({ "path": "/tmp" });

    let (status, _) = call(&app, post("/api/v1/scan", Some(&admin), body.clone())).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "an admin TOKEN opened a key-scoped route"
    );
    let (status, _) = call(&app, post("/api/v1/scan", None, body.clone())).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // A real key without scan:trigger is Forbidden, not Unauthorized —
    // the credential is valid, the answer is about permission.
    let status_only = scan_key(&app, &admin, json!(["status:read"])).await;
    let (status, _) = call(&app, post("/api/v1/scan", Some(&status_only), body)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// The same key, in either header.
///
/// `X-Api-Key` is what every *arr application sends, and plurx read only
/// `Authorization: Bearer`. A perfectly good key therefore came back 401 —
/// which reads as "your key is wrong" and sends you off to re-mint a
/// credential that was never the problem. The `plx_` prefix is what
/// separates a key from a login token, and it does that identically
/// whichever header carried the secret, so being fussy bought nothing.
#[tokio::test]
async fn a_key_works_in_either_header() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let body = json!({ "path": "/definitely/not/a/library/root" });

    // Authorization: Bearer — reaches the handler, which then rejects the
    // path rather than the credential.
    let (bearer, _) = call(&app, post("/api/v1/scan", Some(&key), body.clone())).await;

    // X-Api-Key must reach exactly the same place.
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v1/scan")
        .header("content-type", "application/json")
        .header("x-api-key", &key)
        .body(axum::body::Body::from(body.to_string()))
        .expect("request");
    let (header, _) = call(&app, req).await;
    assert_eq!(
        header, bearer,
        "X-Api-Key must authenticate the same key Authorization does"
    );
    assert_ne!(
        header,
        StatusCode::UNAUTHORIZED,
        "a valid key must not read as a bad one"
    );

    // And it still routes on the prefix: a login token in that header is
    // the wrong KIND of credential, not a permission problem.
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v1/scan")
        .header("content-type", "application/json")
        .header("x-api-key", &admin)
        .body(axum::body::Body::from(body.to_string()))
        .expect("request");
    let (status, _) = call(&app, req).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a user token in X-Api-Key must not open a key-scoped route"
    );
}

/// A path-mapping mistake between two containers is the likeliest failure
/// of this whole integration. The error has to diagnose itself.
#[tokio::test]
async fn a_path_outside_every_library_names_the_roots() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let dir = crate::test_tempdir().expect("tmp");
    let (status, _) = call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "Movies", "kind": "movies", "paths": [dir.path()] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let elsewhere = crate::test_tempdir().expect("tmp2");
    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({ "path": elsewhere.path(), "correlation_id": "t-42-a3f9c1" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"], "path is not under any library root");
    assert!(
        body["roots"]
            .as_array()
            .expect("roots")
            .iter()
            .any(|r| r.as_str() == Some(&dir.path().display().to_string())),
        "the roots plurx checked must be in the body: {body}"
    );
}

#[tokio::test]
async fn a_relative_path_is_refused_with_a_reason() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let (status, body) = call(
        &app,
        post("/api/v1/scan", Some(&key), json!({ "path": "movies/Heat" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("absolute"),
        "{body}"
    );
}

/// Ask for a scan and get the finished answer, whichever path it took.
///
/// Both outcomes are contract: 200 when the library is idle, 202 + a
/// request id when a scan is already running (creating a library starts
/// one, so this is the common case, not an edge). The point of the queue
/// is that a 202 still ends in the same answer — so the helper follows it
/// and the assertions are about the RESULT, not about which door it came
/// through.
async fn scan_and_settle(app: &Router, key: &str, body: Value) -> Value {
    let (status, first) = call(app, post("/api/v1/scan", Some(key), body)).await;
    if status == StatusCode::OK {
        return first;
    }
    assert_eq!(
        status,
        StatusCode::ACCEPTED,
        "unexpected scan response: {first}"
    );
    let id = first["request_id"].as_str().expect("request id").to_owned();
    for _ in 0..200 {
        let (status, rec) = call(app, get(&format!("/api/v1/scan/requests/{id}"), Some(key))).await;
        assert_eq!(status, StatusCode::OK, "{rec}");
        match rec["status"].as_str() {
            Some("done") => return rec,
            Some("failed") => panic!("queued scan failed: {rec}"),
            _ => tokio::time::sleep(std::time::Duration::from_millis(25)).await,
        }
    }
    panic!("queued scan never completed — the pending queue was dropped, not drained");
}

/// A request that arrives while the library is scanning must be QUEUED,
/// not dropped. Importing a season fires one per episode within seconds,
/// and `trigger` returning false for all but the first would leave most
/// of the season unindexed with nothing anywhere saying so.
#[tokio::test]
async fn a_request_during_a_running_scan_is_queued_and_still_answered() {
    let (app, state) = test_app_with_state();
    let _worker = scan_worker(&state);
    let admin = setup_admin(&app).await;
    // `scan:trigger` alone: following the 202 reads the request this key
    // created, which contract v2 allows without `status:read`.
    let key = scan_key(&app, &admin, json!(["scan:trigger"])).await;

    let dir = crate::test_tempdir().expect("tmp");
    let movie = dir.path().join("Heat (1995)");
    std::fs::create_dir_all(&movie).expect("mkdir");
    std::fs::write(movie.join("Heat (1995).mkv"), b"x").expect("write");
    // Creating the library starts a scan, so the next request lands busy.
    call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "Movies", "kind": "movies", "paths": [dir.path()] }),
        ),
    )
    .await;

    let rec = scan_and_settle(
        &app,
        &key,
        json!({ "path": movie, "correlation_id": "t-7-bbb" }),
    )
    .await;
    assert!(
        rec["report"].is_object(),
        "a queued request must end with a real report: {rec}"
    );
    assert_eq!(rec["correlation_id"], "t-7-bbb");
}

/// A queue that will not take the request answers 503, not 500.
///
/// Monarr retries any 5xx, so the import was never lost — but for a day
/// its health page said "plurx returned 500: internal server error" for
/// every import while nothing in plurx was broken: the durable queue was
/// full of settled history and refusing admissions. 503 with the refusal
/// in the body says what happened and that trying again is the answer.
#[tokio::test]
async fn a_refused_scan_admission_is_a_503_with_the_reason() {
    let (app, _state) = test_app_with_state();
    // No scan worker: every request stays pending, so the per-library
    // bound fills without anything having to be slow.
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger", "status:read"])).await;
    let dir = crate::test_tempdir().expect("tmp");
    let movie = dir.path().join("Heat (1995)");
    std::fs::create_dir_all(&movie).expect("mkdir");
    std::fs::write(movie.join("Heat (1995).mkv"), b"x").expect("write");
    call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "Movies", "kind": "movies", "paths": [dir.path()] }),
        ),
    )
    .await;
    let bound = plurx_core::store::background_jobs_library::MAX_LIBRARY_REQUESTS;
    // Creating the library queued its own full scan, which is one of the
    // bound's slots; the targeted requests take the rest.
    let mut admitted = 0;
    let mut refused = None;
    for index in 0..=bound {
        let (status, body) = call(
            &app,
            post(
                "/api/v1/scan",
                Some(&key),
                json!({ "path": movie, "correlation_id": format!("bound-{index}") }),
            ),
        )
        .await;
        match status {
            StatusCode::ACCEPTED => admitted += 1,
            StatusCode::SERVICE_UNAVAILABLE => {
                refused = Some(body);
                break;
            }
            other => panic!("request {index}: unexpected {other}: {body}"),
        }
    }
    let refused = refused.expect("the bound must be reached and answered");
    assert!(admitted >= bound - 1, "admitted only {admitted} of {bound}");
    let message = refused["error"].as_str().expect("error text");
    assert!(
        message.contains("refused") && message.contains("QueueFull"),
        "the body must name the refusal so the caller can read it: {message}"
    );
}

/// The happy path: a real folder under a real library, scanned now, with
/// the answer in the response rather than a promise to look later.
#[tokio::test]
async fn a_scan_returns_the_report_and_what_it_placed() {
    let (app, state) = test_app_with_state();
    let _worker = scan_worker(&state);
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger", "status:read"])).await;

    let dir = crate::test_tempdir().expect("tmp");
    let movie = dir.path().join("Heat (1995)");
    std::fs::create_dir_all(&movie).expect("mkdir");
    std::fs::write(movie.join("Heat (1995).mkv"), b"x").expect("write");
    call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "Movies", "kind": "movies", "paths": [dir.path()] }),
        ),
    )
    .await;

    let body = scan_and_settle(
        &app,
        &key,
        json!({
            "path": movie,
            "ids": { "tmdb": 949 },
            "hint": "movie",
            "correlation_id": "t-42-a3f9c1",
            "source": "monarr"
        }),
    )
    .await;
    // `added` when this request indexed it; `unchanged` when the
    // library's own start-up scan got there first. Either way the file
    // is in the library and the caller was told which item it became —
    // asserting `added` specifically would be asserting a race.
    assert!(
        body["report"]["added"].as_i64().unwrap_or(0)
            + body["report"]["unchanged"].as_i64().unwrap_or(0)
            >= 1,
        "nothing was recorded: {body}"
    );
    assert_eq!(
        body["correlation_id"], "t-42-a3f9c1",
        "the id must come back, or a caller cannot tie the answer to its question"
    );
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 1);
    let item_id = items[0]["item_id"].as_i64().expect("item id");
    assert!(items[0]["file_id"].as_i64().expect("file id") > 0);

    // The ids the caller supplied were applied — this is what lets plurx
    // skip title+year guessing, which is the step that puts the wrong
    // poster on a remake.
    let (status, item) = call(&app, get(&format!("/api/v1/items/{item_id}"), Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        item["item"]["tmdb_id"], 949,
        "caller-supplied id not applied: {item}"
    );

    // And the request is inspectable afterwards, by the key that made it.
    let request_id = body["request_id"].as_str().expect("request id");
    let (status, rec) = call(
        &app,
        get(&format!("/api/v1/scan/requests/{request_id}"), Some(&key)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{rec}");
    assert_eq!(rec["status"], "done");
    assert_eq!(rec["correlation_id"], "t-42-a3f9c1");
    assert_eq!(rec["source"], "monarr");
}

/// Curator announces book imports through the same targeted-scan seam as
/// video. The path identifies the local edition; explicit Curator keys are
/// the only evidence Cinema uses to relate text and audio editions.
#[tokio::test]
async fn a_curator_book_import_reaches_the_books_library() {
    let (app, state) = test_app_with_state();
    let _worker = scan_worker(&state);
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger", "status:read"])).await;

    let dir = crate::test_tempdir().expect("tmp");
    let book = dir.path().join("Ursula K. Le Guin/The Dispossessed");
    std::fs::create_dir_all(&book).expect("mkdir");
    std::fs::write(book.join("The Dispossessed.epub"), b"epub fixture").expect("write");
    call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "Books", "kind": "books", "paths": [dir.path()] }),
        ),
    )
    .await;

    let body = scan_and_settle(
        &app,
        &key,
        json!({
            "path": book,
            "hint": "book",
            "book": {
                "title": "The Dispossessed",
                "author": "Ursula K. Le Guin",
                "medium": "ebook",
                "work_id": "curator:openlibrary:OL87320W",
                "edition_id": "curator:item:84:ebook"
            },
            "correlation_id": "t-84-books",
            "source": "monarr"
        }),
    )
    .await;
    assert_eq!(body["correlation_id"], "t-84-books");
    let item_id = body["items"][0]["item_id"].as_i64().expect("item id");
    let (status, detail) = call(&app, get(&format!("/api/v1/items/{item_id}"), Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["item"]["kind"], "book");
    assert_eq!(detail["item"]["title"], "The Dispossessed");
    assert_eq!(detail["item"]["author"], "Ursula K. Le Guin");
    assert_eq!(
        detail["item"]["book_work_id"],
        "curator:openlibrary:OL87320W"
    );
    assert_eq!(detail["item"]["book_edition_id"], "curator:item:84:ebook");
    assert_eq!(detail["item"]["book_metadata_source"], "curator");
}

#[tokio::test]
async fn curator_book_metadata_is_bounded_and_books_only() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger"])).await;

    let books = crate::test_tempdir().expect("books");
    let book_path = books.path().join("Book");
    std::fs::create_dir_all(&book_path).expect("book dir");
    std::fs::write(book_path.join("Book.epub"), b"epub fixture").expect("book file");
    call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "Books", "kind": "books", "paths": [books.path()] }),
        ),
    )
    .await;

    let base = json!({
        "path": book_path,
        "hint": "book",
        "book": {
            "title": "Book",
            "author": "Author",
            "medium": "ebook",
            "work_id": "curator:work:1",
            "edition_id": "curator:edition:1"
        }
    });
    let mut hostile_cover = base.clone();
    hostile_cover["book"]["cover_url"] = json!("https://example.com/cover.jpg");
    let (status, body) = call(&app, post("/api/v1/scan", Some(&key), hostile_cover)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"]
        .as_str()
        .unwrap_or_default()
        .contains("Open Library"));

    let mut wrong_medium = base;
    wrong_medium["book"]["medium"] = json!("pdf");
    let (status, body) = call(&app, post("/api/v1/scan", Some(&key), wrong_medium)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let movies = crate::test_tempdir().expect("movies");
    std::fs::write(movies.path().join("Movie.mkv"), b"movie").expect("movie");
    call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "Movies", "kind": "movies", "paths": [movies.path()] }),
        ),
    )
    .await;
    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({
                "path": movies.path(),
                "hint": "book",
                "book": {
                    "title": "Not a book",
                    "author": "Author",
                    "medium": "ebook",
                    "work_id": "curator:work:2",
                    "edition_id": "curator:edition:2"
                }
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"]
        .as_str()
        .unwrap_or_default()
        .contains("Books library"));
}

/// The rail is absent, not broken, when no Curator is paired — and a
/// paired Curator that is down must not take the home screen with it.
#[tokio::test]
async fn the_coming_soon_rail_is_absent_unpaired_and_empty_when_monarr_is_down() {
    let app = test_app();
    let admin = setup_admin(&app).await;

    let (status, body) = call(&app, get("/api/v1/coming-soon", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["configured"], false, "nothing paired: {body}");
    assert_eq!(body["entries"].as_array().expect("entries").len(), 0);

    // Point it at a port with nothing on it.
    let (status, _) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "monarr_url": "http://127.0.0.1:1", "monarr_api_key": "k" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = call(&app, get("/api/v1/coming-soon", Some(&admin))).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a Curator that is down must not fail the home screen: {body}"
    );
    assert_eq!(body["configured"], true);
    assert_eq!(body["entries"].as_array().expect("entries").len(), 0);
}

/// The whole point of proxying: the Curator key stays on the server. A
/// browser holding it would hold a credential that can edit the library.
#[tokio::test]
async fn the_rail_forwards_the_calendar_without_handing_out_the_key() {
    use axum::routing::get as axget;
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = seen.clone();
    let curator = axum::Router::new().route(
        "/api/v1/calendar",
        axget(move |headers: axum::http::HeaderMap| {
            let sink = sink.clone();
            async move {
                if let Some(k) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
                    sink.lock().expect("lock").push(k.to_owned());
                }
                axum::Json(json!([
                    { "date": "2026-08-01", "kind": "episode", "mediaItemId": 7,
                      "title": "Severance", "detail": "S02E01 — Hello", "hasFile": false }
                ]))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    tokio::spawn(async move {
        let _ = axum::serve(listener, curator).await;
    });

    let app = test_app();
    let admin = setup_admin(&app).await;
    call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "monarr_url": base, "monarr_api_key": "monarr-secret" }),
        ),
    )
    .await;

    let (status, body) = call(&app, get("/api/v1/coming-soon", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let entries = body["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 1, "{body}");
    assert_eq!(entries[0]["title"], "Severance");
    assert_eq!(entries[0]["detail"], "S02E01 — Hello");
    assert_eq!(entries[0]["has_file"], false);
    // Curator's own item id is not forwarded: it means nothing here, and
    // publishing it invites somebody to build on it.
    assert!(entries[0].get("mediaItemId").is_none(), "{body}");

    assert_eq!(
        seen.lock().expect("lock").as_slice(),
        ["monarr-secret"],
        "plurxd must present the key itself"
    );
    let raw = serde_json::to_string(&body).expect("json");
    assert!(
        !raw.contains("monarr-secret"),
        "the key reached the browser: {raw}"
    );
}

/// The rail prefers the show's poster plurx already has.
///
/// A series whose next episode is airing often already has a poster in
/// plurx. That copy wins over Curator's provider reference, and it is
/// resolved by TMDB id, never by title, for the same reason every other
/// seam in this integration is. Entries without either source still fall
/// back to initials rather than borrowing an unrelated local poster.
#[tokio::test]
async fn the_rail_wears_the_artwork_plurx_already_has() {
    use axum::routing::get as axget;
    let curator = axum::Router::new().route(
        "/api/v1/calendar",
        axget(|| async {
            axum::Json(json!([
                // In the library: TMDB 1399, and the id is the SHOW's.
                { "date": "2026-08-01", "kind": "episode", "mediaItemId": 7,
                  "title": "The Show", "detail": "S04E02 — Griffin Incident",
                  "hasFile": false, "tmdbId": 1399 },
                // Not in the library: nothing local to wear.
                { "date": "2026-08-02", "kind": "movie", "mediaItemId": 8,
                  "title": "Some Film", "detail": "", "hasFile": false,
                  "tmdbId": 999999,
                  "posterPath": "https://static.tvmaze.com/poster.jpg" },
                // No ids at all: must not match the first row of its kind.
                { "date": "2026-08-03", "kind": "movie", "mediaItemId": 9,
                  "title": "Nameless", "detail": "", "hasFile": false }
            ]))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    tokio::spawn(async move {
        let _ = axum::serve(listener, curator).await;
    });

    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let lib = state
        .store
        .create_library(&plurx_core::domain::NewLibrary {
            name: "TV".into(),
            kind: plurx_core::domain::LibraryKind::Shows,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("lib");
    let show = state
        .store
        .insert_item(&plurx_core::domain::NewItem {
            library_id: lib.id,
            kind: plurx_core::domain::ItemKind::Show,
            parent_id: None,
            title: "The Show".into(),
            year: Some(2022),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("show");
    state
        .store
        .apply_metadata(
            show,
            &plurx_core::domain::MetadataPatch {
                tmdb_id: Some(1399),
                poster_path: Some("show.jpg".into()),
                ..Default::default()
            },
        )
        .await
        .expect("patch");
    std::fs::create_dir_all(&state.artwork_dir).expect("artwork dir");
    std::fs::write(state.artwork_dir.join("show.jpg"), b"show poster").expect("show poster");
    let provider_url =
        reqwest::Url::parse("https://static.tvmaze.com/poster.jpg").expect("provider URL");
    let provider_file = super::comingsoon::artwork_cache_filename(&provider_url);
    std::fs::write(state.artwork_dir.join(&provider_file), b"future poster")
        .expect("provider poster");
    // A movie that also holds TMDB 1399. The id spaces are separate, so
    // this must NOT be picked for the episode row.
    let decoy = state
        .store
        .insert_item(&plurx_core::domain::NewItem {
            library_id: lib.id,
            kind: plurx_core::domain::ItemKind::Movie,
            parent_id: None,
            title: "Decoy".into(),
            year: Some(2001),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("decoy");
    state
        .store
        .apply_metadata(
            decoy,
            &plurx_core::domain::MetadataPatch {
                tmdb_id: Some(1399),
                poster_path: Some("decoy.jpg".into()),
                ..Default::default()
            },
        )
        .await
        .expect("patch");

    call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "monarr_url": base, "monarr_api_key": "k" }),
        ),
    )
    .await;

    let (status, body) = call(&app, get("/api/v1/coming-soon", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let e = body["entries"].as_array().expect("entries");
    assert_eq!(e.len(), 3, "{body}");

    assert_eq!(
        e[0]["poster"], "/api/v1/images/show.jpg",
        "an airing episode must wear its SHOW's poster: {body}"
    );
    assert_eq!(e[0]["item_id"], show, "and click through to the show");

    assert_eq!(
        e[1]["poster"],
        format!("/api/v1/images/{provider_file}"),
        "a film not yet in the library uses Curator's cached provider art: {body}"
    );
    assert!(e[1].get("item_id").is_none());

    assert!(
        e[2].get("poster").is_none(),
        "an entry with no ids must match nothing — matching the first row \
             of its kind would put the wrong picture on the wrong title: {body}"
    );

    // Curator's ids are for resolving, not for publishing.
    assert!(e[0].get("tmdb_id").is_none(), "{body}");
    assert!(e[0].get("imdb_id").is_none(), "{body}");
}

/// A settings page that only repeats what you typed cannot answer "did
/// it work". This one says whether Curator actually answered.
#[tokio::test]
async fn the_monarr_card_says_whether_the_pairing_actually_works() {
    let app = test_app();
    let admin = setup_admin(&app).await;

    let (status, body) = call(&app, get("/api/v1/monarr/status", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["configured"], false, "nothing paired yet: {body}");
    assert_eq!(body["reachable"], false);

    // Paired but pointing at nothing: configured, and honest about it.
    call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "monarr_url": "http://127.0.0.1:1", "monarr_api_key": "k" }),
        ),
    )
    .await;
    let (_, body) = call(&app, get("/api/v1/monarr/status", Some(&admin))).await;
    assert_eq!(body["configured"], true);
    assert_eq!(body["reachable"], false, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("cannot reach"),
        "the reason must be readable, got {body}"
    );

    // A Curator that answers, and one that rejects the key: different
    // problems, different fixes, so they must not read the same.
    use axum::routing::get as axget;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    tokio::spawn(async move {
        let curator = axum::Router::new().route(
            "/api/v1/system/status",
            axget(|headers: axum::http::HeaderMap| async move {
                if headers.get("x-api-key").and_then(|v| v.to_str().ok()) != Some("right") {
                    return axum::http::StatusCode::UNAUTHORIZED.into_response();
                }
                axum::Json(json!({ "version": "0.9.0" })).into_response()
            }),
        );
        let _ = axum::serve(listener, curator).await;
    });

    call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "monarr_url": base.clone(), "monarr_api_key": "wrong" }),
        ),
    )
    .await;
    let (_, body) = call(&app, get("/api/v1/monarr/status", Some(&admin))).await;
    assert_eq!(body["reachable"], false);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("rejected the API key"),
        "a bad key must not read as an unreachable server: {body}"
    );

    call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "monarr_url": base, "monarr_api_key": "right" }),
        ),
    )
    .await;
    let (_, body) = call(&app, get("/api/v1/monarr/status", Some(&admin))).await;
    assert_eq!(body["reachable"], true, "{body}");
    assert_eq!(body["version"], "0.9.0");

    // A bare host is what a person types, and it used to produce
    // "builder error" — a message about our HTTP client rather than
    // about their setting. It is completed on save, and the settings
    // response shows the completed form so the fix is visible rather
    // than magic.
    let bare = base.trim_start_matches("http://").to_owned();
    let (_, body) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "monarr_url": bare, "monarr_api_key": "right" }),
        ),
    )
    .await;
    assert_eq!(
        body["monarr_url"], base,
        "a schemeless host must be completed on save, and shown back: {body}"
    );
    let (_, body) = call(&app, get("/api/v1/monarr/status", Some(&admin))).await;
    assert_eq!(
        body["reachable"], true,
        "a bare host must still work: {body}"
    );
}

/// The URL people actually type, and what plurx dials for it.
#[test]
fn a_bare_host_is_completed_with_monarrs_own_default_port() {
    use super::comingsoon::normalize_monarr_url as norm;
    // Nothing but a host: assume http and Curator's default port, because
    // there is nothing else it could mean.
    assert_eq!(
        norm("host.docker.internal"),
        "http://host.docker.internal:7676"
    );
    assert_eq!(norm("  monarr/ "), "http://monarr:7676");
    // A port given without a scheme is a port they chose: keep it.
    assert_eq!(norm("monarr:9000"), "http://monarr:9000");
    // A scheme given is a decision made — respected in full, including
    // the implied port. Guessing 7676 onto an https URL behind a reverse
    // proxy would break a setup that was already correct.
    assert_eq!(
        norm("https://monarr.example.com"),
        "https://monarr.example.com"
    );
    assert_eq!(norm("http://10.0.0.4:7676/"), "http://10.0.0.4:7676");
    // Empty stays empty: "not configured" is a state, not a bad URL.
    assert_eq!(norm("   "), "");
}

/// A typo must come back as a typo, never as nonsense.
///
/// The first version of this matched on the literal `://`, so one
/// mistyped slash did not look like a scheme, was treated as a bare
/// hostname, and came back as `http://http:/monarr:7676:7676`. The
/// person then cannot see what they typed, and the error is about our
/// guess rather than their input.
#[test]
fn a_mistyped_url_is_repaired_or_returned_untouched_never_mangled() {
    use super::comingsoon::normalize_monarr_url as norm;

    // One slash is unambiguous: nothing else could be meant.
    assert_eq!(norm("http:/monarr:7676"), "http://monarr:7676");
    assert_eq!(
        norm("https:/monarr.example.com"),
        "https://monarr.example.com"
    );
    // ...and it must not then also acquire a second port.
    assert!(!norm("http:/monarr:7676").contains(":7676:7676"));

    // Anything that cannot be turned into a real URL comes straight
    // back (bar the trailing-slash trim), so the failure message names
    // their string rather than our guess at it.
    for bad in ["http://", "http:", "://monarr", ":7676", "http://:7676"] {
        let out = norm(bad);
        assert_eq!(
            out, bad,
            "unrepairable input must come back exactly as typed, got {out:?}"
        );
    }

    // Nothing this function produces may fail to parse. That is the
    // property the original bug violated.
    for input in [
        "monarr",
        "monarr:7676",
        "http:/monarr:7676",
        "http://monarr:7676",
        "https://monarr.example.com/",
        "10.0.0.4",
        "[::1]:7676",
    ] {
        let out = norm(input);
        assert!(
            reqwest::Url::parse(&out).is_ok(),
            "norm({input:?}) produced {out:?}, which is not a URL"
        );
    }
}

/// Nothing is sent until an admin turns it on. This is the guard on a
/// decision with a cost: per-user watch state is viewing history, and
/// this ships it to an application that has no other reason to hold it.
#[tokio::test]
async fn watch_state_goes_nowhere_until_someone_turns_it_on() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let lib = state
        .store
        .create_library(&plurx_core::domain::NewLibrary {
            name: "Movies".into(),
            kind: plurx_core::domain::LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("lib");
    let movie = state
        .store
        .insert_item(&plurx_core::domain::NewItem {
            library_id: lib.id,
            kind: plurx_core::domain::ItemKind::Movie,
            parent_id: None,
            title: "Heat".into(),
            year: Some(1995),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("movie");
    state
        .store
        .apply_metadata(
            movie,
            &plurx_core::domain::MetadataPatch {
                tmdb_id: Some(949),
                ..Default::default()
            },
        )
        .await
        .expect("ids");

    // Off (the default): marking watched queues nothing.
    let (status, _) = call(
        &app,
        post(
            &format!("/api/v1/items/{movie}/scrobble"),
            Some(&admin),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    settle().await;
    assert!(
        state.store.due_watched(10).await.expect("due").is_empty(),
        "watch state left plurx without anyone enabling it"
    );

    // On: an actual transition queues one, addressed by id.
    let (status, _) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "monarr_url": "http://monarr:7676", "monarr_api_key": "k",
                        "monarr_watched_sync": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Marking something already watched is not news. The film is still
    // watched from the click above, so this announces nothing — otherwise
    // a double-click on a series would re-announce every episode in it.
    let (status, _) = call(
        &app,
        post(
            &format!("/api/v1/items/{movie}/scrobble"),
            Some(&admin),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    settle().await;
    assert!(
        state.store.due_watched(10).await.expect("due").is_empty(),
        "a redundant mark announced itself anyway"
    );

    // A real un-watch → watch round trip announces each step once, in order:
    // the mark is held behind the unmark for the same user and title.
    for action in ["unscrobble", "scrobble"] {
        let (status, _) = call(
            &app,
            post(
                &format!("/api/v1/items/{movie}/{action}"),
                Some(&admin),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    settle().await;

    let queued = state.store.due_watched(10).await.expect("due");
    assert_eq!(queued.len(), 1, "nothing queued once enabled");
    let unmark: serde_json::Value = serde_json::from_str(&queued[0].payload).expect("payload json");
    assert_eq!(unmark["event"], "unwatched");
    let head = queued.into_iter().next().expect("head");
    state
        .store
        .settle_watched(&plurx_core::store::OutboxEntry {
            attempts: 1,
            status: "ok".into(),
            ..head
        })
        .await
        .expect("deliver the unmark");
    let queued = state.store.due_watched(10).await.expect("due");
    assert_eq!(queued.len(), 1, "the mark follows its unmark");
    let ev: serde_json::Value = serde_json::from_str(&queued[0].payload).expect("payload json");
    assert_eq!(ev["event"], "watched");
    assert_eq!(ev["source"], "mark");
    assert_eq!(ev["kind"], "movie");
    assert_eq!(ev["tmdb"], 949);
    assert_eq!(ev["user"], "paul", "per-user by decision: {ev}");
    assert!(ev["watched_at"].as_i64().unwrap_or(0) > 0);
    assert!(
        ev["seq"].as_i64() > unmark["seq"].as_i64(),
        "{unmark} then {ev}"
    );
    assert!(ev["issuer"].is_string(), "{ev}");
}

/// A Plex client's mark is told to Curator like any other: the event is
/// written by the store in the mark itself, so no protocol adapter can forget
/// to send it.
#[tokio::test]
async fn a_plex_mark_is_announced_like_a_native_one() {
    let (app, state, _runtime) = test_state_with_runtime().await;
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;
    state
        .store
        .apply_metadata(
            s.movie,
            &plurx_core::domain::MetadataPatch {
                tmdb_id: Some(949),
                ..Default::default()
            },
        )
        .await
        .expect("ids");
    state
        .store
        .put_setting(plurx_core::store::keys::MONARR_WATCHED_SYNC, "1")
        .await
        .expect("consent");
    let request = Request::builder()
        .uri(format!("/:/scrobble?key={}", s.movie))
        .header("x-plex-token", &admin)
        .body(Body::empty())
        .expect("req");
    assert!(status_of(&app, request).await.is_success());
    let queued = state.store.due_watched(10).await.expect("due");
    assert_eq!(queued.len(), 1, "a Plex mark was not announced");
    let ev: serde_json::Value = serde_json::from_str(&queued[0].payload).expect("payload json");
    assert_eq!(ev["event"], "watched");
    assert_eq!(ev["source"], "mark");
    assert_eq!(ev["tmdb"], 949);
}

/// An item Curator could not match is not worth sending. Sending a title
/// and letting Curator guess is the exact mistake the rest of this
/// integration exists to remove, just pointed the other way.
#[tokio::test]
async fn an_item_with_no_ids_is_not_announced() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let lib = state
        .store
        .create_library(&plurx_core::domain::NewLibrary {
            name: "Movies".into(),
            kind: plurx_core::domain::LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("lib");
    let movie = state
        .store
        .insert_item(&plurx_core::domain::NewItem {
            library_id: lib.id,
            kind: plurx_core::domain::ItemKind::Movie,
            parent_id: None,
            title: "Some Home Movie".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("movie");
    call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "monarr_url": "http://monarr:7676", "monarr_api_key": "k",
                        "monarr_watched_sync": true }),
        ),
    )
    .await;

    call(
        &app,
        post(
            &format!("/api/v1/items/{movie}/scrobble"),
            Some(&admin),
            json!({}),
        ),
    )
    .await;
    settle().await;
    assert!(
        state.store.due_watched(10).await.expect("due").is_empty(),
        "an unidentifiable item was announced anyway"
    );
}

/// Let spawned side effects of a request run before asserting on them.
async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

/// Wait until no admitted scan request is queued or running.
async fn settle_admitted_scans(state: &AppState) {
    for _ in 0..200 {
        let requests = state.jobs.scan_requests().await;
        if !requests
            .iter()
            .any(|request| matches!(request.status.as_str(), "queued" | "running"))
        {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("an admitted scan never finished");
}

/// The counters that answer "is the fast path actually being used?".
///
/// A plurx scanning 400 times a day tells you nothing. 398 scheduled and
/// 2 targeted tells you the integration has quietly stopped and the slow
/// sweep is carrying everything — which looks completely fine from the
/// library, just slower, for as long as nobody checks.
#[tokio::test]
async fn scans_and_notifications_are_counted_by_what_asked_for_them() {
    let (app, state) = test_state();
    let _worker = scan_worker(&state);
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger", "status:read"])).await;

    let dir = crate::test_tempdir().expect("tmp");
    let movie = dir.path().join("Heat (1995)");
    std::fs::create_dir_all(&movie).expect("mkdir");
    std::fs::write(movie.join("Heat (1995).mkv"), b"x").expect("write");
    // Creating a library is a manual scan.
    call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "Movies", "kind": "movies", "paths": [dir.path()] }),
        ),
    )
    .await;
    scan_and_settle(&app, &key, json!({ "path": movie, "source": "monarr" })).await;

    // A request plurx cannot place still counts as contact: it proves
    // the caller reached us with a working key, which is what separates
    // "fix the path mapping" from "check the URL".
    let (status, _) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({ "path": "/nowhere/at/all", "source": "monarr" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (_, counts) = state.jobs.metrics().snapshot();
    assert_eq!(counts, 2, "both requests reached plurx, so both count");

    // The library's own scan and the placed request are two durable jobs
    // admitted before the worker has taken either, and nothing orders their
    // claims: on a busy runner the targeted one runs first and settles while
    // the manual scan is still queued. A scan is counted when it starts, so
    // read the counters once every admitted scan has finished.
    settle_admitted_scans(&state).await;
    let (by_trigger, _) = state.jobs.metrics().snapshot();
    let map: std::collections::HashMap<_, _> = by_trigger.into_iter().collect();
    assert!(map["manual"] >= 1, "creating a library is a manual scan");
    assert!(
        map["targeted"] >= 1,
        "the placed request was a targeted scan"
    );
    assert_eq!(map["scheduled"], 0);

    // And it is all visible without reading the log.
    let (status, sys) = call(&app, get("/api/v1/system", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{sys}");
    assert_eq!(sys["integration"]["notifications_received"], 2);
    assert_eq!(sys["integration"]["scans_by_trigger"]["targeted"], 1);
    assert_eq!(
        sys["integration"]["last_notification_source"], "monarr",
        "who last called must be visible: {sys}"
    );

    // The Prometheus surface carries the same two facts.
    let (status, _) = call(&app, get("/metrics", None)).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn repeated_metrics_scrapes_do_not_record_store_operations() {
    let (app, _) = test_state();
    let before = plurx_core::store::prometheus_store_operations();
    for _ in 0..3 {
        let (status, body) = call_text(&app, get("/metrics", None)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("plurx_raft_metric_sample_valid{source=\"local\"} 0"));
    }
    assert_eq!(plurx_core::store::prometheus_store_operations(), before);
}

/// The seam between "another app told us the id" and "go and enrich it".
///
/// These two features can each be right and still combine into an item
/// that is permanently blank: enrichment used to read "has a TMDB id" as
/// "already enriched", so an item that ARRIVED with an id would never be
/// given a title, an overview or a poster. Nothing errors; the item just
/// sits there looking like a filename forever. Asserted end to end
/// because neither half's own tests can see it.
#[tokio::test]
async fn an_item_that_arrives_with_an_id_is_still_queued_for_enrichment() {
    let (app, state) = test_state();
    let _worker = scan_worker(&state);
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger", "status:read"])).await;

    let dir = crate::test_tempdir().expect("tmp");
    let movie = dir.path().join("Heat (1995)");
    std::fs::create_dir_all(&movie).expect("mkdir");
    std::fs::write(movie.join("Heat (1995).mkv"), b"x").expect("write");
    call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "Movies", "kind": "movies", "paths": [dir.path()] }),
        ),
    )
    .await;

    let body = scan_and_settle(
        &app,
        &key,
        json!({ "path": movie, "ids": { "tmdb": 949 }, "hint": "movie", "source": "monarr" }),
    )
    .await;
    let item_id = body["items"][0]["item_id"].as_i64().expect("item id");

    let queued = state
        .store
        .items_needing_metadata(None, false, None)
        .await
        .expect("needing");
    let mine = queued.iter().find(|i| i.id == item_id);
    assert!(
        mine.is_some(),
        "the id-carrying item was dropped from the enrichment queue — it \
             would stay titled after its own filename forever"
    );
    assert_eq!(
        mine.and_then(|i| i.tmdb_id),
        Some(949),
        "and it must carry the id INTO enrichment, so the search is skipped"
    );
}

/// Curator puts a show's id in `series`, not item-level `ids`. The receiver
/// used to build its IdHints Option from `ids` alone, so the authoritative
/// series id disappeared before the scan job ever saw it.
#[tokio::test]
async fn a_series_only_id_reaches_the_show_row() {
    let (app, state) = test_state();
    let _worker = scan_worker(&state);
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger", "status:read"])).await;

    let dir = crate::test_tempdir().expect("tmp");
    let season = dir.path().join("Severance (2022)/Season 01");
    std::fs::create_dir_all(&season).expect("mkdir");
    std::fs::write(season.join("Severance.S01E01.mkv"), b"x").expect("write");
    call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "TV", "kind": "shows", "paths": [dir.path()] }),
        ),
    )
    .await;

    let body = scan_and_settle(
        &app,
        &key,
        json!({
            "path": season,
            "series": { "tmdb": 95396 },
            "hint": "episode",
            "source": "monarr"
        }),
    )
    .await;
    let mut item = state
        .store
        .get_item(body["items"][0]["item_id"].as_i64().expect("episode id"))
        .await
        .expect("get episode")
        .expect("episode");
    while let Some(parent) = item.parent_id {
        item = state
            .store
            .get_item(parent)
            .await
            .expect("get parent")
            .expect("parent");
    }
    assert_eq!(item.kind, plurx_core::domain::ItemKind::Show);
    assert_eq!(
        item.tmdb_id,
        Some(95396),
        "the series field was accepted by HTTP but dropped before apply_ids"
    );
}

#[tokio::test]
async fn scan_identity_hint_rejects_nonpositive_series_id() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({
                "path": "/fixture/series",
                "hint": "episode",
                "series": { "tmdb": 0 }
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"]
        .as_str()
        .is_some_and(|error| error.contains("positive integer")));
}

/// A scan of one folder must not disturb the rest of the library. This is
/// the no-prune property, asserted through the HTTP surface as well as in
/// the core, because it is the one that would destroy data.
#[tokio::test]
async fn a_targeted_scan_leaves_the_rest_of_the_library_alone() {
    let (app, state) = test_app_with_state();
    let _worker = scan_worker(&state);
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger", "status:read"])).await;

    let dir = crate::test_tempdir().expect("tmp");
    for name in ["Heat (1995)", "Alien (1979)"] {
        let d = dir.path().join(name);
        std::fs::create_dir_all(&d).expect("mkdir");
        std::fs::write(d.join(format!("{name}.mkv")), b"x").expect("write");
    }
    let (_, lib) = call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "Movies", "kind": "movies", "paths": [dir.path()] }),
        ),
    )
    .await;
    let lib_id = lib["id"].as_i64().expect("library id");

    // Index both, the normal way.
    for name in ["Heat (1995)", "Alien (1979)"] {
        scan_and_settle(&app, &key, json!({ "path": dir.path().join(name) })).await;
    }
    let (_, before) = call(
        &app,
        get(&format!("/api/v1/libraries/{lib_id}/items"), Some(&admin)),
    )
    .await;
    assert_eq!(before["items"].as_array().expect("items").len(), 2);

    // Re-scan just one of them.
    scan_and_settle(
        &app,
        &key,
        json!({ "path": dir.path().join("Heat (1995)") }),
    )
    .await;

    let (_, after) = call(
        &app,
        get(&format!("/api/v1/libraries/{lib_id}/items"), Some(&admin)),
    )
    .await;
    assert_eq!(
        after["items"].as_array().expect("items").len(),
        2,
        "scanning one folder removed the other — a targeted scan must never prune"
    );
}

/// `?genre=` narrows the grid on the server, and narrows `total` with it.
///
/// The failure this rules out is the easy half-implementation: filter the
/// page but count the library. The grid would then say "48 items", show
/// three, and paginate into empty screens — which reads as a broken
/// server rather than as a filter that works.
#[tokio::test]
async fn a_genre_filter_narrows_the_grid_and_its_total_on_the_server() {
    use plurx_core::domain::{ItemKind, LibraryKind, MetadataPatch, NewItem, NewLibrary};

    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let lib = state
        .store
        .create_library(&NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");

    for (title, genres) in [
        ("Heat", vec!["Action", "Crime"]),
        ("Alien", vec!["Horror", "Science Fiction"]),
        ("Aliens", vec!["Action", "Science Fiction"]),
        ("Paddington", vec![]),
    ] {
        let id = state
            .store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: title.into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        if !genres.is_empty() {
            state
                .store
                .apply_metadata(
                    id,
                    &MetadataPatch {
                        genres: Some(genres.iter().map(|g| (*g).to_owned()).collect()),
                        ..Default::default()
                    },
                )
                .await
                .expect("genres");
        }
    }

    let page = |uri: String| {
        let app = app.clone();
        let admin = admin.clone();
        async move {
            let (status, body) = call(&app, get(&uri, Some(&admin))).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            let titles: Vec<String> = body["items"]
                .as_array()
                .expect("items")
                .iter()
                .map(|i| i["title"].as_str().expect("title").to_owned())
                .collect();
            (titles, body["total"].as_i64().expect("total"))
        }
    };

    // No parameter is byte-for-byte the old behaviour.
    let (all, total) = page(format!("/api/v1/libraries/{}/items", lib.id)).await;
    assert_eq!(all.len(), 4);
    assert_eq!(total, 4);

    let (action, total) = page(format!("/api/v1/libraries/{}/items?genre=Action", lib.id)).await;
    assert_eq!(action, vec!["Aliens".to_owned(), "Heat".to_owned()]);
    assert_eq!(
        total, 2,
        "the total must be the filtered total, not the library's"
    );

    // Case-insensitive: the value comes off a URL somebody typed.
    let (lower, _) = page(format!(
        "/api/v1/libraries/{}/items?genre=science%20fiction",
        lib.id
    ))
    .await;
    assert_eq!(lower, vec!["Alien".to_owned(), "Aliens".to_owned()]);

    // Substrings must not match, or "Action" would drag in "Action &
    // Adventure" and the facet counts would stop adding up.
    let (partial, total) = page(format!("/api/v1/libraries/{}/items?genre=Act", lib.id)).await;
    assert!(partial.is_empty(), "got {partial:?}");
    assert_eq!(total, 0);

    // A genre nobody has is an empty page, not an error.
    let (none, total) = page(format!("/api/v1/libraries/{}/items?genre=Polka", lib.id)).await;
    assert!(none.is_empty());
    assert_eq!(total, 0);

    // Blank means "no filter", not "the genre named empty string".
    let (blank, total) = page(format!("/api/v1/libraries/{}/items?genre=%20", lib.id)).await;
    assert_eq!(blank.len(), 4);
    assert_eq!(total, 4);

    // And the additive DTO field is on every item, always present.
    let (_, body) = call(
        &app,
        get(&format!("/api/v1/libraries/{}/items", lib.id), Some(&admin)),
    )
    .await;
    for item in body["items"].as_array().expect("items") {
        assert!(
            item["genres"].is_array(),
            "every item DTO carries genres, empty rather than absent: {item}"
        );
    }
}

/// Arming the backfill rewinds its cursor.
///
/// The failure this prevents is quiet and permanent: an operator disarms a
/// run half way (or a run ends with titles it could not reach), arms it
/// again later expecting those titles to be retried, and instead the pass
/// resumes past them and reports success having done nothing.
#[tokio::test]
async fn arming_the_genre_backfill_rewinds_its_cursor() {
    use plurx_core::store::keys;

    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;

    // Off by default. An upgrade must not start re-fetching a catalogue.
    let (status, body) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["genre_backfill"], json!(false));

    // Pretend a previous run got half way and stopped.
    state
        .store
        .put_setting(keys::GENRE_BACKFILL_CURSOR, "4242")
        .await
        .expect("cursor");

    let (status, body) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "genre_backfill": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["genre_backfill"], json!(true));
    assert_eq!(
        state
            .store
            .get_setting(keys::GENRE_BACKFILL_CURSOR)
            .await
            .expect("setting")
            .as_deref(),
        Some("0"),
        "arming must start from the top, or the titles the last run \
             skipped are skipped forever"
    );

    // Disarming leaves the cursor alone: a run stopped part way should be
    // resumable by arming it again *without* redoing what it finished, if
    // that is what the operator wants — the rewind is the arm's doing, so
    // it happens at a moment they chose.
    state
        .store
        .put_setting(keys::GENRE_BACKFILL_CURSOR, "99")
        .await
        .expect("cursor");
    let (status, body) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "genre_backfill": false }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["genre_backfill"], json!(false));
    assert_eq!(
        state
            .store
            .get_setting(keys::GENRE_BACKFILL_CURSOR)
            .await
            .expect("setting")
            .as_deref(),
        Some("99")
    );
}

#[tokio::test]
async fn portable_backup_settings_save_without_readiness_gate() {
    use plurx_core::store::keys;

    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let (status, body) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "backup_destination": "/mnt/nas/plurx-backups",
                "backup_schedule_utc": "03:17",
                "backup_keep": 9
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["backup_destination"], "/mnt/nas/plurx-backups");
    assert_eq!(body["backup_schedule_utc"], "03:17");
    assert_eq!(body["backup_keep"], 9);
    assert_eq!(
        state
            .store
            .get_setting(keys::BACKUP_DESTINATION)
            .await
            .expect("read saved backup destination")
            .as_deref(),
        Some("/mnt/nas/plurx-backups")
    );

    let (status, _) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "backup_destination": "relative/path" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn developer_playback_switches_persist_and_apply_their_documented_defaults() {
    use plurx_core::store::keys;

    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let (status, initial) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{initial}");
    assert_eq!(initial["playback_control_protocol_v1"], json!(true));
    assert_eq!(initial["prepared_quality_handoff"], json!(true));
    assert_eq!(initial["automatic_decoder_recovery"], json!(false));
    assert!(!state.transcode.automatic_decoder_recovery_enabled());
    assert_eq!(
        state
            .store
            .get_setting(keys::PLAYBACK_CONTROL_PROTOCOL_V1)
            .await
            .expect("setting"),
        None,
        "the default-on value remains implicit until an operator changes it"
    );
    assert_eq!(
        state
            .store
            .get_setting(keys::PREPARED_QUALITY_HANDOFF)
            .await
            .expect("setting"),
        None,
        "the prepared-handoff default remains implicit until it is changed"
    );

    for enabled in [false, true] {
        let (status, body) = call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                json!({ "playback_control_protocol_v1": enabled }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["playback_control_protocol_v1"], json!(enabled));
        assert_eq!(
            state
                .store
                .get_setting(keys::PLAYBACK_CONTROL_PROTOCOL_V1)
                .await
                .expect("setting")
                .as_deref(),
            Some(if enabled { "1" } else { "0" })
        );
    }
    for enabled in [false, true] {
        let (status, body) = call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                json!({ "prepared_quality_handoff": enabled }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["prepared_quality_handoff"], json!(enabled));
        assert_eq!(
            state
                .store
                .get_setting(keys::PREPARED_QUALITY_HANDOFF)
                .await
                .expect("setting")
                .as_deref(),
            Some(if enabled { "1" } else { "0" })
        );
    }
    for enabled in [true, false] {
        let (status, body) = call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                json!({ "automatic_decoder_recovery": enabled }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["automatic_decoder_recovery"], json!(enabled));
        assert_eq!(
            state.transcode.automatic_decoder_recovery_enabled(),
            enabled
        );
        assert_eq!(
            state
                .store
                .get_setting(keys::AUTOMATIC_DECODER_RECOVERY)
                .await
                .expect("setting")
                .as_deref(),
            Some(if enabled { "1" } else { "0" })
        );
    }
}

/// The verified-decode request is stored, and the node's answer to it is
/// reported separately.
///
/// Three facts, three fields. The request is what an operator asked for;
/// the published answer is what this node decided at start and what
/// planning actually reads; `pending_restart` is the gap between them.
/// Collapsing any pair would let a surface claim a change that has not
/// happened, or hide one that has been saved.
///
/// The specific refusal this host reports is deliberately not asserted:
/// `diagnostic_policy()` is a process global shared by every test in this
/// binary, so pinning its exact value here would make this gate depend on
/// test order. What is asserted is the shape — which is what the surface
/// promises.
#[tokio::test]
async fn hevc_copy_override_saves_without_readiness_and_controls_admission() {
    use plurx_core::store::keys;
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    assert!(
        !crate::transcode::unverified_hevc_copy_enabled(state.store.as_ref())
            .await
            .expect("default")
    );
    for enabled in [true, false] {
        let (status, body) = call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                json!({"hevc_unverified_copy": enabled}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["hevc_unverified_copy"], json!(enabled));
        assert_eq!(
            state
                .store
                .get_setting(keys::HEVC_UNVERIFIED_COPY)
                .await
                .expect("saved setting")
                .as_deref(),
            Some(if enabled { "1" } else { "0" })
        );
        assert_eq!(
            crate::transcode::unverified_hevc_copy_enabled(state.store.as_ref())
                .await
                .expect("policy"),
            enabled
        );
    }
}

#[tokio::test]
async fn the_verified_decode_request_is_stored_and_the_node_answers_it_separately() {
    use plurx_core::store::keys;

    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let (status, initial) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{initial}");
    assert_eq!(initial["decoder_health_qualified_artifacts"], json!(false));
    assert_eq!(
        state
            .store
            .get_setting(keys::DECODER_HEALTH_QUALIFIED_ARTIFACTS)
            .await
            .expect("setting"),
        None,
        "an upgrade must not rotate a node's transcode cache keys implicitly"
    );
    assert_eq!(
        initial["decoder_health_qualification"]["namespace"],
        json!(plurx_core::transcode::UNQUALIFIED_ARTIFACT_NAMESPACE)
    );
    assert_eq!(
        initial["decoder_health_qualification"]["enforcing"],
        json!(false)
    );
    assert_eq!(
        initial["decoder_health_qualification"]["policy_enabled"],
        json!(false)
    );
    assert_eq!(
        initial["decoder_health_qualification"]["requested_namespace"],
        json!(plurx_core::transcode::UNQUALIFIED_ARTIFACT_NAMESPACE)
    );
    assert_eq!(
        initial["decoder_health_qualification"]["path_scoped"],
        json!(true)
    );
    assert_eq!(
        initial["decoder_health_qualification"]["refusal"],
        json!("not_requested")
    );
    assert_eq!(
        initial["decoder_health_qualification"]["pending_restart"],
        json!(false)
    );

    for enabled in [true, false] {
        let (status, body) = call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                json!({ "decoder_health_qualified_artifacts": enabled }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["decoder_health_qualified_artifacts"], json!(enabled));
        assert_eq!(
            state
                .store
                .get_setting(keys::DECODER_HEALTH_QUALIFIED_ARTIFACTS)
                .await
                .expect("setting")
                .as_deref(),
            Some(if enabled { "1" } else { "0" })
        );
        // Requested or not, this host has no covering contract, so the
        // node stays where it is — and says which of the two reasons it
        // is, so the request and the state can never be confused.
        assert_eq!(
            body["decoder_health_qualification"]["namespace"],
            json!(plurx_core::transcode::UNQUALIFIED_ARTIFACT_NAMESPACE),
            "a request the node cannot honour must not move its key space"
        );
        // The published answer does not move: this node published at
        // start, and a live rotation of its cache key space is exactly
        // what the milestone refuses to do.
        assert_eq!(
            body["decoder_health_qualification"]["pending_restart"],
            json!(enabled),
            "a saved request that is not yet in force says so"
        );
        assert_eq!(
            body["decoder_health_qualification"]["refusal"],
            json!("not_requested"),
            "the published answer describes what this node published, and \
                 nothing has republished it"
        );
        assert!(
            body["decoder_health_qualification"]["explanation"]
                .as_str()
                .is_some_and(|explanation| explanation.ends_with('.')),
            "a refusal an operator cannot act on is the same as none"
        );
        // And the running manager agrees with what the surface reported.
        assert_eq!(
            state.transcode.artifact_qualification(),
            plurx_core::transcode::ArtifactQualification::Unqualified
        );
    }
}

#[tokio::test]
async fn live_tv_settings_are_runtime_only_generation_cas_and_advisory_enable() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let (status, initial) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{initial}");
    assert_eq!(initial["live_tv_enabled"], json!(false));
    assert_eq!(initial["live_tv_device_ipv4"], json!(""));
    assert_eq!(initial["live_tv_config_generation"], json!(0));

    let (status, refused_enable) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "live_tv_enabled": true,
                "live_tv_device_ipv4": "8.8.8.8",
                "live_tv_config_generation": 0
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused_enable}");
    assert_eq!(
        state
            .store
            .get_setting(plurx_core::store::keys::LIVE_TV_CONFIG_GENERATION)
            .await
            .expect("generation"),
        None,
        "a failed enable must not publish any part of the tuple"
    );

    let owner = initial["live_tv_owner_node_id"]
        .as_str()
        .expect("owner node");
    let (status, saved) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "live_tv_device_ipv4": "10.42.4.20",
                "live_tv_owner_node_id": owner,
                "live_tv_max_sessions": 2,
                "live_tv_output_height": 1080,
                "live_tv_config_generation": 0
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["live_tv_enabled"], json!(false));
    assert_eq!(saved["live_tv_device_ipv4"], json!("10.42.4.20"));
    assert_eq!(saved["live_tv_owner_node_id"], json!(owner));
    assert_eq!(saved["live_tv_max_sessions"], json!(2));
    assert_eq!(saved["live_tv_output_height"], json!(1080));
    assert_eq!(saved["live_tv_config_generation"], json!(1));

    let (status, stale) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "live_tv_max_sessions": 1,
                "live_tv_config_generation": 0
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{stale}");
    let (status, unchanged) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{unchanged}");
    assert_eq!(unchanged["live_tv_max_sessions"], json!(2));
    assert_eq!(unchanged["live_tv_output_height"], json!(1080));
    assert_eq!(unchanged["live_tv_config_generation"], json!(1));

    let original_name = unchanged["server_name"].clone();
    let (status, mixed_aggregate) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "server_name": "must-not-commit",
                "live_tv_enabled": false,
                "live_tv_config_generation": 0
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{mixed_aggregate}");
    let (status, after_mixed) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{after_mixed}");
    assert_eq!(after_mixed["server_name"], original_name);
    assert_eq!(after_mixed["live_tv_config_generation"], json!(1));

    let (status, mixed_enable) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "live_tv_enabled": true,
                "live_tv_max_sessions": 1,
                "live_tv_config_generation": 1
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{mixed_enable}");
    assert_eq!(mixed_enable["live_tv_enabled"], true);
    assert_eq!(mixed_enable["live_tv_max_sessions"], 1);
    assert_eq!(mixed_enable["live_tv_config_generation"], 2);
}

#[tokio::test]
async fn android_display_mode_checkbox_saves_without_live_tv_generation() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;

    for enabled in [true, false] {
        // Exact Android checkbox body: this ordinary playback preference
        // deliberately carries no Live TV tuple generation.
        let (status, saved) = call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                json!({"playback_display_mode_match": enabled}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["playback_display_mode_match"], json!(enabled));
        assert_eq!(
            state
                .store
                .get_setting(plurx_core::store::keys::PLAYBACK_DISPLAY_MODE_MATCH)
                .await
                .expect("setting")
                .as_deref(),
            Some(if enabled { "1" } else { "0" })
        );
    }
}

/// Readiness is advisory. Malformed or public addresses still refuse,
/// and stale generations return 409. But "the tuner did not answer just now" is a thing the operator is
/// *told*, not a thing they are held to — a feature nobody can switch on
/// is a feature nobody can diagnose.
#[tokio::test]
async fn live_tv_enable_reports_unmet_readiness_without_refusing_the_enable() {
    let (app, _state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let (status, initial) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{initial}");
    let owner = initial["live_tv_owner_node_id"]
        .as_str()
        .expect("owner node");

    let (status, saved) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "live_tv_device_ipv4": "10.42.4.20",
                "live_tv_owner_node_id": owner,
                "live_tv_config_generation": 0
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");

    // Nothing on 10.42.4.20 answers in a test process, so every device
    // readiness check is red. The enable still lands.
    let (status, enabled) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "live_tv_enabled": true,
                "live_tv_config_generation": 1
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "an unreachable tuner must not be able to hold the switch down: {enabled}"
    );
    assert_eq!(enabled["live_tv_enabled"], json!(true));
    assert_eq!(enabled["live_tv_config_generation"], json!(2));

    // Disabling and clearing the address can be saved together.
    let (status, no_address) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "live_tv_enabled": false,
                "live_tv_device_ipv4": "",
                "live_tv_config_generation": 2
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{no_address}");
    assert_eq!(no_address["live_tv_enabled"], false);
    assert_eq!(no_address["live_tv_device_ipv4"], "");
}

/// The three guide keys are information settings: same generation CAS,
/// but they do not have to wait for a maintenance window, because turning
/// a read-only feed on cannot take a tuner away from anybody.
#[tokio::test]
async fn live_tv_guide_settings_save_while_enabled_and_are_still_validated() {
    let (app, _state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let (_, initial) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(initial["live_tv_guide_source"], json!("off"));
    assert_eq!(initial["live_tv_guide_hours"], json!(24));
    let owner = initial["live_tv_owner_node_id"]
        .as_str()
        .expect("owner node");

    let (status, _) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "live_tv_device_ipv4": "10.42.4.20",
                "live_tv_owner_node_id": owner,
                "live_tv_config_generation": 0
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({"live_tv_enabled": true, "live_tv_config_generation": 1}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, guide) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "live_tv_guide_source": "hdhomerun",
                "live_tv_guide_hours": 48,
                "live_tv_config_generation": 2
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "an information setting must not require draining viewers: {guide}"
    );
    assert_eq!(guide["live_tv_guide_source"], json!("hdhomerun"));
    assert_eq!(guide["live_tv_guide_hours"], json!(48));
    assert_eq!(guide["live_tv_enabled"], json!(true));
    assert_eq!(guide["live_tv_config_generation"], json!(3));

    // A tuner edit is permitted while enabled and advances the fencing generation.
    let (status, tuner) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({"live_tv_max_sessions": 1, "live_tv_config_generation": 3}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tuner}");
    assert_eq!(tuner["live_tv_config_generation"], 4);

    for (body, reason) in [
        (
            json!({"live_tv_guide_source": "sideloaded", "live_tv_config_generation": 4}),
            "unknown source",
        ),
        (
            json!({"live_tv_guide_source": "xmltv", "live_tv_config_generation": 4}),
            "xmltv with no URL",
        ),
        (
            json!({"live_tv_xmltv_url": "file:///etc/passwd", "live_tv_config_generation": 4}),
            "non-http URL",
        ),
        (
            json!({"live_tv_xmltv_url": "https://u:p@x.invalid/g.xml", "live_tv_config_generation": 4}),
            "URL with userinfo",
        ),
        (
            json!({"live_tv_guide_hours": 400, "live_tv_config_generation": 4}),
            "look-ahead out of range",
        ),
    ] {
        let (status, refused) = call(&app, put("/api/v1/settings", Some(&admin), body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reason}: {refused}");
    }

    let (_, unchanged) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(unchanged["live_tv_guide_source"], json!("hdhomerun"));
    assert_eq!(unchanged["live_tv_config_generation"], json!(4));
}

#[tokio::test]
async fn live_tv_deinterlace_output_is_an_independent_advisory_setting() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    state
        .store
        .put_setting(plurx_core::store::keys::LIVE_TV_ENABLED, "1")
        .await
        .expect("mark Live TV enabled");

    let (status, saved) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({"live_tv_deinterlace_output": "frame"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["live_tv_deinterlace_output"], json!("frame"));
    assert_eq!(saved["live_tv_enabled"], json!(true));
    assert_eq!(saved["live_tv_config_generation"], json!(0));

    let (status, invalid) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({"live_tv_deinterlace_output": "double"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    let (_, current) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(current["live_tv_deinterlace_output"], json!("frame"));
}

#[tokio::test]
async fn live_tv_legacy_owner_metadata_never_requires_physical_fence_recovery() {
    use plurx_core::store::keys;
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    state
        .store
        .put_settings(&[
            (keys::LIVE_TV_ENABLED, "1"),
            (keys::LIVE_TV_DEVICE_IPV4, "10.42.4.20"),
            (keys::LIVE_TV_OWNER_NODE_ID, "lost-owner-a"),
            (keys::LIVE_TV_CONFIG_GENERATION, "7"),
            (keys::LIVE_TV_TRANSITION_FROM_OWNER_NODE_ID, "lost-owner-a"),
            (keys::LIVE_TV_TRANSITION_DRAIN_BEFORE, "7"),
        ])
        .await
        .expect("legacy owner metadata");
    let (status, disabled) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({"live_tv_enabled": false, "live_tv_config_generation": 7}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{disabled}");
    assert_eq!(disabled["live_tv_enabled"], false);
    assert_eq!(disabled["live_tv_transition_from_owner_node_id"], "");
    assert_eq!(disabled["live_tv_transition_drain_before"], 0);

    // A client may still send the old owner field, but it cannot control placement.
    let (status, saved) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({"live_tv_owner_node_id": "replacement-b", "live_tv_config_generation": 8}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["live_tv_owner_node_id"], state.node_id);
    let enable = json!({"live_tv_enabled":true, "live_tv_config_generation":9});
    let (status, _) = call(&app, put("/api/v1/settings", None, enable.clone())).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (first, second) = tokio::join!(
        call(&app, put("/api/v1/settings", Some(&admin), enable.clone())),
        call(&app, put("/api/v1/settings", Some(&admin), enable)),
    );
    let statuses = [first.0, second.0];
    assert_eq!(statuses.iter().filter(|s| **s == StatusCode::OK).count(), 1);
    assert_eq!(
        statuses
            .iter()
            .filter(|s| **s == StatusCode::CONFLICT)
            .count(),
        1
    );
    let (_, saved) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(saved["live_tv_enabled"], true);
    assert_eq!(saved["live_tv_config_generation"], 10);
    assert_eq!(saved["live_tv_transition_from_owner_node_id"], "");
}

#[tokio::test]
async fn live_tv_legacy_fenced_owner_attestation_is_still_accepted_and_ignored() {
    // No shipped client constructs `live_tv_fenced_owner` today, but the
    // Apple and Android settings models still define it and an older
    // client may send it. #537 removed the attestation's meaning, not the
    // field: a save carrying it must be accepted, must not stage a
    // handoff barrier, and must leave placement on the answering node.
    use plurx_core::store::keys;
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    state
        .store
        .put_settings(&[
            (keys::LIVE_TV_DEVICE_IPV4, "10.42.4.20"),
            (keys::LIVE_TV_CONFIG_GENERATION, "3"),
        ])
        .await
        .expect("seed Live TV settings");
    let attestation = json!({
        "owner_node_id": "lost-owner-a",
        "drain_before_generation": 3,
        "stopped_and_restart_prevented": true,
    });
    // Beside a real Live TV field, the way the legacy client model sends it.
    let (status, saved) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "live_tv_owner_node_id": "replacement-b",
                "live_tv_max_sessions": 2,
                "live_tv_fenced_owner": attestation.clone(),
                "live_tv_config_generation": 3,
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["live_tv_max_sessions"], 2);
    assert_eq!(saved["live_tv_owner_node_id"], state.node_id);
    assert_eq!(saved["live_tv_transition_from_owner_node_id"], "");
    assert_eq!(saved["live_tv_transition_drain_before"], 0);
    assert_eq!(saved["live_tv_config_generation"], 4);

    // Alone, it is still a Live TV save: accepted under the generation
    // CAS, changing nothing but the generation.
    let (status, saved) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({"live_tv_fenced_owner": attestation, "live_tv_config_generation": 4}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["live_tv_max_sessions"], 2);
    assert_eq!(saved["live_tv_owner_node_id"], state.node_id);
    assert_eq!(saved["live_tv_transition_from_owner_node_id"], "");
    assert_eq!(saved["live_tv_transition_drain_before"], 0);
    assert_eq!(saved["live_tv_config_generation"], 5);
}

#[tokio::test]
async fn live_tv_placement_and_ingest_refuse_household_bearers_before_admission() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    // Protocol 4's permanent-owner relay is superseded by protocol 5's
    // replicated claim. Its removed routes must never admit tuner work.
    for path in [
        "/_internal/v1/live-tv/placement",
        "/_internal/v1/live-tv/process",
        "/_internal/v1/live-tv/ingest",
    ] {
        let response = app
            .clone()
            .oneshot(post(path, Some(&admin), json!({})))
            .await
            .expect("response");
        // Unknown paths intentionally return the app shell. They must not
        // return a relay admission or a tuner stream to a household bearer.
        assert!(
            response
                .headers()
                .get(axum::http::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with("text/html")),
            "{path} must remain an unrouted app-shell fallback"
        );
    }
    assert!(state.live_tv.activities().is_empty());
}

#[tokio::test]
async fn live_tv_quorum_loss_fences_channels_and_stops_readiness_before_device_work() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let (status, settings) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    let owner = settings["live_tv_owner_node_id"]
        .as_str()
        .expect("owner node");
    let (status, saved) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "live_tv_device_ipv4": "10.42.4.20",
                "live_tv_owner_node_id": owner,
                "live_tv_config_generation": 0
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");

    state.cluster.test_fence().validation_set_ready(false).await;
    let (status, readiness) = call(&app, get("/api/v1/live-tv/readiness", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{readiness}");
    assert_eq!(readiness["ready"], false);
    assert!(readiness["snapshot"].is_null(), "{readiness}");
    let authority = readiness["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["id"] == "serving_authority")
        .expect("serving-authority check");
    assert_eq!(authority["ready"], false);

    let (status, channels) = call(&app, get("/api/v1/live-tv/channels", Some(&admin))).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{channels}");
    assert_eq!(channels["code"], "serving_fenced");

    let response = app
        .clone()
        .oneshot(post(
            crate::live_tv::SNAPSHOT_PATH,
            None,
            json!({"generation": 1, "force": false, "probe_graph": false}),
        ))
        .await
        .expect("internal fenced response");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

/// N1's two settings move as one complete replicated pair. JSON null
/// clears the optional quality override. The response shows the requested
/// values; the manager carries the separately validated effective answer
/// used by sessions.
#[tokio::test]
async fn content_and_reordered_vod_preferences_save_without_readiness_gate() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    // Content-aware encoding is always on: an old client's field is accepted,
    // ignored and never stored, and the GET keeps reporting `true`.
    for (enabled, frames) in [(true, 2), (false, 0)] {
        let (status, result) = call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                json!({"content_aware_encoding": enabled, "vod_reorder_frames": frames}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["content_aware_encoding"], true);
        assert_eq!(result["vod_reorder_frames"], frames);
        assert_eq!(
            state
                .store
                .get_setting("transcode.content_aware_encoding")
                .await
                .expect("fixture succeeds"),
            None
        );
    }
    let (status, _) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({"content_aware_encoding": true, "vod_reorder_frames": 3}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn rate_control_settings_validate_publish_and_restore() {
    use plurx_core::transcode::{EffectiveRateControl, Encoder};

    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let (status, initial) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        initial["transcode_rate_mode"].is_null(),
        "an unset pair must read back as unset, not as the family default a client \
             would then write back as an explicit bitrate pin: {initial}"
    );
    assert!(initial["transcode_quality"].is_null(), "{initial}");
    let family = state.transcode.encoder_for_preference("");
    assert_eq!(
        initial["transcode_rate_mode_default"],
        family.default_rate_mode().as_str(),
        "{initial}"
    );
    assert_eq!(
        initial["transcode_rate_mode_default_encoder"],
        family.family_name(),
        "{initial}"
    );
    assert_eq!(
        initial["transcode_quality_default"],
        family.default_quality(),
        "{initial}"
    );

    let (status, bad) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "transcode_rate_mode": "cq",
                "transcode_quality": null
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");

    let (status, partial) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "transcode_rate_mode": "quality" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{partial}");
    assert!(
        partial["error"]
            .as_str()
            .is_some_and(|error| error.contains("provided together")),
        "{partial}"
    );

    let save_quality = || {
        call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                json!({
                    "transcode_rate_mode": "quality",
                    "transcode_quality": 22
                }),
            ),
        )
    };
    // The real encoder probe may defer under runner load. Retry that response
    // with the same request and still require a validated publication.
    let (mut status, mut quality) = save_quality().await;
    for _ in 0..2 {
        if status != StatusCode::CONFLICT
            || !quality["error"]
                .as_str()
                .is_some_and(|message| message.starts_with("rate-control validation deferred"))
        {
            break;
        }
        (status, quality) = save_quality().await;
    }
    assert_eq!(status, StatusCode::OK, "{quality}");
    assert_eq!(quality["transcode_rate_mode"], "quality");
    assert_eq!(quality["transcode_quality"], 22);
    assert_eq!(
        state.transcode.effective_rate_control(Encoder::Software),
        EffectiveRateControl::Qvbr { quality: 22 },
        "the production software args were behavior-probed before publication"
    );

    let (status, restored) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "transcode_rate_mode": "bitrate",
                "transcode_quality": null
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(restored["transcode_rate_mode"], "bitrate");
    assert!(restored["transcode_quality"].is_null(), "{restored}");
    assert_eq!(
        state.transcode.effective_rate_control(Encoder::Software),
        EffectiveRateControl::Vbr
    );
    assert_eq!(
        state
            .store
            .get_setting_pair(
                plurx_core::store::keys::TRANSCODE_RATE_MODE,
                plurx_core::store::keys::TRANSCODE_QUALITY,
            )
            .await
            .expect("settings pair")
            .0
            .as_deref(),
        Some("bitrate"),
        "an explicit bitrate persists as an explicit choice"
    );

    // An unrelated Save must not touch the pair.
    let (status, unrelated) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "stream_readrate": "4" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{unrelated}");
    assert_eq!(unrelated["transcode_rate_mode"], "bitrate");

    // JSON null is the explicit "return to each family's default".
    let (status, cleared) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "transcode_rate_mode": null,
                "transcode_quality": null
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert!(cleared["transcode_rate_mode"].is_null(), "{cleared}");
    assert!(cleared["transcode_quality"].is_null(), "{cleared}");
    let (stored_mode, stored_quality) = state
        .store
        .get_setting_pair(
            plurx_core::store::keys::TRANSCODE_RATE_MODE,
            plurx_core::store::keys::TRANSCODE_QUALITY,
        )
        .await
        .expect("settings pair");
    assert_eq!(
        crate::transcode::normalize_rate_control_request(
            stored_mode.as_deref(),
            stored_quality.as_deref(),
        ),
        (None, None, false),
        "the cleared pair must read back as unset, not as an explicit bitrate"
    );
    assert_eq!(
        state.transcode.effective_rate_control(Encoder::Software),
        EffectiveRateControl::Vbr,
        "every family default is still Bitrate"
    );

    // A null mode still travels as one complete pair.
    let (status, half) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "transcode_rate_mode": null }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{half}");
}

#[tokio::test]
async fn rate_control_settings_return_conflict_without_mutating_while_a_viewer_waits() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let _viewer = state.transcode.test_mark_live_waiting();

    let (status, body) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "transcode_rate_mode": "quality",
                "transcode_quality": 22
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|error| error.contains("validation deferred")),
        "{body}"
    );
    assert_eq!(
        state
            .store
            .get_setting_pair(
                plurx_core::store::keys::TRANSCODE_RATE_MODE,
                plurx_core::store::keys::TRANSCODE_QUALITY,
            )
            .await
            .expect("settings pair"),
        (None, None),
        "the rejected PUT must not write either requested field"
    );
}

#[tokio::test]
async fn settings_report_a_corrupt_quality_pair_as_fail_closed_bitrate() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    state
        .store
        .put_settings(&[
            (plurx_core::store::keys::TRANSCODE_RATE_MODE, "quality"),
            (plurx_core::store::keys::TRANSCODE_QUALITY, "256"),
        ])
        .await
        .expect("corrupt durable pair");

    let (status, settings) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["transcode_rate_mode"], "bitrate");
    assert!(settings["transcode_quality"].is_null(), "{settings}");
}

#[tokio::test]
async fn analysis_retry_settings_are_bounded_and_publish_atomically() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let (status, initial) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{initial}");
    assert_eq!(initial["analysis_max_attempts"], 5);
    assert_eq!(initial["analysis_lease_secs"], 60);
    assert_eq!(initial["analysis_backoff_base_secs"], 5);
    assert_eq!(initial["analysis_backoff_max_secs"], 300);

    let (status, updated) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "analysis_max_attempts": 3,
                "analysis_lease_secs": 90,
                "analysis_backoff_base_secs": 7,
                "analysis_backoff_max_secs": 77
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["analysis_max_attempts"], 3);
    assert_eq!(updated["analysis_lease_secs"], 90);
    assert_eq!(updated["analysis_backoff_base_secs"], 7);
    assert_eq!(updated["analysis_backoff_max_secs"], 77);

    let (status, invalid) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "analysis_backoff_base_secs": 100,
                "analysis_backoff_max_secs": 50
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    assert_eq!(
        state
            .store
            .get_setting_pair(
                plurx_core::store::keys::ANALYSIS_BACKOFF_BASE_SECS,
                plurx_core::store::keys::ANALYSIS_BACKOFF_MAX_SECS,
            )
            .await
            .expect("retry settings"),
        (Some("7".to_owned()), Some("77".to_owned())),
        "an invalid pair cannot partially replace the durable policy"
    );
}

#[tokio::test]
async fn subtitle_window_setting_round_trips_and_clamps_corrupt_storage() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let key = plurx_core::store::keys::SUBTITLE_WINDOW_SECS;

    let (status, initial) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{initial}");
    assert_eq!(initial["subtitle_window_secs"], 200);

    for (stored, expected) in [("0", 30), ("99999", 900)] {
        state
            .store
            .put_setting(key, stored)
            .await
            .expect("corrupt stored subtitle window");
        let (status, settings) = call(&app, get("/api/v1/settings", Some(&admin))).await;
        assert_eq!(status, StatusCode::OK, "{settings}");
        assert_eq!(settings["subtitle_window_secs"], expected);
    }

    let (status, updated) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({"subtitle_window_secs": 200}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["subtitle_window_secs"], 200);

    for invalid in [29, 901] {
        let (status, body) = call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                json!({"subtitle_window_secs": invalid}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            body["error"]
                .as_str()
                .is_some_and(|error| error.contains("between 30 and 900")),
            "{body}"
        );
    }
    assert_eq!(
        state.store.get_setting(key).await.expect("stored setting"),
        Some("200".to_owned())
    );
}

#[tokio::test]
async fn an_unknown_request_id_is_a_404() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["status:read"])).await;
    let (status, _) = call(&app, get("/api/v1/scan/requests/sr-nope", Some(&key))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Settings used to call every server "plurx": the shipped default name, the
/// same on every node. A signed-in reader is now told the node's hostname and
/// a label built from it; the public identity route still carries neither.
#[tokio::test]
async fn a_signed_in_reader_is_told_the_node_hostname_and_a_label_from_it() {
    let mut state = test_state_without_router();
    state.server_name = "plurx".into();
    state.node_hostname = Some("lab6".into());
    let app = router(state);

    let (_, public) = call(&app, get("/api/v1/server", None)).await;
    assert!(public.get("hostname").is_none(), "{public}");
    assert_eq!(
        call(&app, get("/api/v1/server/node", None)).await.0,
        StatusCode::UNAUTHORIZED
    );

    let token = setup_admin(&app).await;
    let (status, node) = call(&app, get("/api/v1/server/node", Some(&token))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(node, json!({"hostname": "lab6", "display_name": "lab6"}));

    // A chosen name is kept; the hostname still says which machine.
    let (status, _) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&token),
            json!({"server_name": "Living Room"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, node) = call(&app, get("/api/v1/server/node", Some(&token))).await;
    assert_eq!(
        node,
        json!({"hostname": "lab6", "display_name": "Living Room"})
    );

    let (_, system) = call(&app, get("/api/v1/system", Some(&token))).await;
    assert_eq!(system["hostname"], "lab6");
    assert_eq!(system["display_name"], "Living Room");
}

#[tokio::test]
async fn setup_then_login_flow() {
    let app = test_app();

    // Fresh server reports setup_required.
    let (_, info) = call(&app, get("/api/v1/server", None)).await;
    assert_eq!(info["setup_required"], true);

    // Setup creates the admin and returns a working token.
    let token = setup_admin(&app).await;
    let (status, me) = call(&app, get("/api/v1/me", Some(&token))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["username"], "paul");
    assert_eq!(me["is_admin"], true);

    // setup_required now false; a second setup is rejected.
    let (_, info) = call(&app, get("/api/v1/server", None)).await;
    assert_eq!(info["setup_required"], false);

    let (status, _) = call(
        &app,
        post(
            "/api/v1/setup",
            None,
            json!({ "username": "x", "password": "supersecret" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Login with the right/wrong password.
    let (status, body) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "paul", "password": "supersecret" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["token"].is_string());
    let (status, _) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "paul", "password": "wrong" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// The device label is the only caller-chosen, caller-repeatable field in
/// `tokens`, and `TOKEN_SUMMARY_MAX` bounds inventory rows but not bytes.
/// Bound it where it is created, and refuse the oversized body before the
/// handler ever parses it.
#[tokio::test]
async fn login_bounds_the_device_label_and_caps_its_request_body() {
    use plurx_core::store::MAX_DEVICE_LABEL_BYTES;

    let app = test_app();
    let admin = setup_admin(&app).await;

    let at_bound = "d".repeat(MAX_DEVICE_LABEL_BYTES);
    let (status, body) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "paul", "password": "supersecret", "device": at_bound }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a label at the bound must log in: {body}"
    );

    let over_bound = "d".repeat(MAX_DEVICE_LABEL_BYTES + 1);
    let (status, body) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "paul", "password": "supersecret", "device": over_bound }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "one byte over the bound must be refused, not stored: {body}"
    );
    assert!(body["error"]
        .as_str()
        .unwrap_or_default()
        .contains("device label"));

    // A megabyte body is refused by the route's own limit, before the
    // JSON is parsed, before any password work, and before the Store.
    let (status, _) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({
                "username": "paul",
                "password": "supersecret",
                "device": "d".repeat(1024 * 1024)
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    // Exactly two sessions exist: setup's, and the one at the bound. The
    // refused attempts minted nothing.
    let (status, devices) = call(&app, get("/api/v1/me/devices", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{devices}");
    let devices = devices.as_array().expect("device array");
    assert_eq!(devices.len(), 2);
    // The label at the bound is stored whole, not silently shortened.
    assert!(devices
        .iter()
        .any(|row| row["device"].as_str() == Some(at_bound.as_str())));
}

/// M1's contract is that a second sign-out queues behind the first rather
/// than receiving a 503 while the server still honours its bearer. Hold
/// the single active slot the way a live fence does, so the contention is
/// a fact of the test rather than a race it hopes to win.
#[tokio::test]
async fn two_concurrent_logouts_queue_behind_one_operation_and_both_succeed() {
    let (app, state) = test_app_with_state();
    let first = setup_admin(&app).await;
    let (status, body) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "paul", "password": "supersecret", "device": "Kitchen" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let second = body["token"].as_str().expect("second token").to_owned();

    let held = state
        .cache_only_admin_proofs
        .acquire_revocation_operation()
        .await
        .expect("the test owns the active revocation slot");

    let mut signouts = Vec::new();
    for token in [first.clone(), second.clone()] {
        let app = app.clone();
        signouts.push(tokio::spawn(async move {
            call(&app, post("/api/v1/auth/logout", Some(&token), json!({}))).await
        }));
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    for signout in &signouts {
        assert!(
            !signout.is_finished(),
            "a sign-out behind a running fence must queue, not be refused"
        );
    }

    drop(held);
    for signout in signouts {
        let (status, body) = signout.await.expect("sign-out task");
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["ok"], true);
    }

    // Two bearers cleared, two rows gone.
    for token in [&first, &second] {
        assert_eq!(
            call(&app, get("/api/v1/me", Some(token))).await.0,
            StatusCode::UNAUTHORIZED
        );
    }
    assert!(state
        .store
        .list_tokens_for_user(1)
        .await
        .expect("inventory")
        .is_empty());
}

/// The other side of the bound: past the admission wait the caller is
/// still refused, and a refused caller leaves nothing behind — no claim,
/// no armed fence, no deleted row.
#[tokio::test]
async fn a_logout_that_waits_out_the_admission_window_is_refused_and_changes_nothing() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let (status, body) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "paul", "password": "supersecret", "device": "Kitchen" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let second = body["token"].as_str().expect("second token").to_owned();

    let held = state
        .cache_only_admin_proofs
        .acquire_revocation_operation()
        .await
        .expect("the test owns the active revocation slot");

    let started = Instant::now();
    let (status, body) = call(&app, post("/api/v1/auth/logout", Some(&second), json!({}))).await;
    let waited = started.elapsed();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(
        waited >= extract::REVOCATION_ADMISSION_WAIT,
        "the caller must actually wait its admission window, not fail fast: {waited:?}"
    );
    drop(held);

    // Nothing was revoked and no fence was armed: both sessions still
    // authenticate and both rows are still listed.
    for token in [&admin, &second] {
        assert_eq!(
            call(&app, get("/api/v1/me", Some(token))).await.0,
            StatusCode::OK
        );
    }
    let (_, devices) = call(&app, get("/api/v1/me/devices", Some(&admin))).await;
    assert_eq!(devices.as_array().expect("device array").len(), 2);
}

/// A file-backed app plus a second handle on the same database, for the
/// one thing a request cannot do: make a token look 91 days idle.
fn test_app_with_fixture_store() -> (Router, AppState, SqliteStore) {
    let (app, state, fixture, _) = test_app_with_fixture_store_and_runtime(None);
    (app, state, fixture)
}

/// [`test_app_with_fixture_store`] holding a real node resource runtime, for
/// a test whose route serves a direct play; keep the fixture alive with it.
async fn test_app_with_fixture_store_with_runtime() -> (
    Router,
    AppState,
    SqliteStore,
    Option<crate::test_runtime::RealRuntime>,
) {
    test_app_with_fixture_store_and_runtime(crate::test_runtime::for_finite_serving().await)
}

fn test_app_with_fixture_store_and_runtime(
    runtime: Option<crate::test_runtime::RealRuntime>,
) -> (
    Router,
    AppState,
    SqliteStore,
    Option<crate::test_runtime::RealRuntime>,
) {
    let base = crate::test_temp_path(format!("plurx-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&base).expect("test directory");
    let db = base.join("plurx.db");
    let store = SqliteStore::open(&db).expect("store");
    let fixture = SqliteStore::open(&db).expect("fixture handle");
    let state = crate::test_state::new_with_runtime(
        "test".into(),
        Arc::new(store),
        test_dirs(&base),
        "test-node".into(),
        Default::default(),
        Default::default(),
        Arc::new(crate::logbuf::LogBuffer::new(64)),
        runtime
            .as_ref()
            .map(crate::test_runtime::RealRuntime::handle),
    );
    (router(state.clone()), state, fixture, runtime)
}

#[tokio::test]
async fn shared_token_only_revocation_preserves_other_device_reader_grants() {
    let (app, state) = test_app_with_state();
    let reader_token = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let login = auth::login_user(
        &state,
        None,
        &axum::http::HeaderMap::new(),
        auth::LoginRequest {
            username: "paul".into(),
            password: "supersecret".into(),
            device: Some("compatibility fixture".into()),
        },
    )
    .await
    .expect("shared login");
    let reader_hash = plurx_core::auth::hash_token(&reader_token);
    let compat_hash = plurx_core::auth::hash_token(&login.token);
    let reader_grant = plurx_core::auth::hash_token("fixture-reader-grant");
    let compat_grant = plurx_core::auth::hash_token("fixture-compat-grant");
    for (id, token_hash, source_token_hash) in [
        ("reader", &reader_grant, &reader_hash),
        ("compat", &compat_grant, &compat_hash),
    ] {
        state
            .store
            .create_file_grant(plurx_core::store::NewFileGrant {
                id: id.into(),
                token_hash: token_hash.clone(),
                file_id: seeded.file,
                user_id: login.user.id,
                source_token_hash: source_token_hash.clone(),
                created_at: 1_000,
                expires_at: i64::MAX,
            })
            .await
            .expect("file grant");
    }
    assert_eq!(
        extract::authenticate_user_token(&state, &login.token)
            .await
            .expect("shared authority")
            .id,
        login.user.id
    );
    let exclusion =
        internal_auth_revocation::ClusterCacheRevocation::begin_digest(&state, &compat_hash)
            .await
            .expect("exact revocation exclusion");
    auth::revoke_token_under_exclusion(&state, &compat_hash, exclusion)
        .await
        .expect("token-only revoke");
    assert!(extract::authenticate_user_token(&state, &login.token)
        .await
        .is_err());
    assert_eq!(
        extract::authenticate_user_token(&state, &reader_token)
            .await
            .expect("other device stays signed in")
            .id,
        login.user.id
    );
    let reader = state
        .store
        .file_grant_by_hash(&reader_grant)
        .await
        .expect("reader lookup")
        .expect("reader row");
    assert!(reader.source_active);
    assert_eq!(reader.revoked_at, None);
    let retired = state
        .store
        .file_grant_by_hash(&compat_grant)
        .await
        .expect("own grant lookup")
        .expect("own grant row");
    assert!(!retired.source_active);
    // Native logout retains its existing broader file-grant revocation.
    let (status, body) = call(
        &app,
        post("/api/v1/auth/logout", Some(&reader_token), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(state
        .store
        .file_grant_by_hash(&reader_grant)
        .await
        .expect("native scope lookup")
        .expect("reader row")
        .revoked_at
        .is_some());
}

#[tokio::test]
async fn compatibility_login_replaces_only_its_scope_after_password_verification() {
    let (app, state) = test_app_with_state();
    let native = setup_admin(&app).await;
    let headers = axum::http::HeaderMap::new();
    let request = || auth::LoginRequest {
        username: "paul".into(),
        password: "supersecret".into(),
        device: Some("living room".into()),
    };
    let family = plurx_core::store::JellyfinClientFamily::Infuse;
    let first = auth::login_jellyfin_user(&state, None, &headers, request(), "device-one", family)
        .await
        .expect("initial compatibility login");
    let other = auth::login_jellyfin_user(&state, None, &headers, request(), "device-two", family)
        .await
        .expect("other device login");
    let android = auth::login_jellyfin_user(
        &state,
        None,
        &headers,
        request(),
        "device-one",
        plurx_core::store::JellyfinClientFamily::AndroidTv,
    )
    .await
    .expect("other family login");
    let mut bad = request();
    bad.password = "wrong".into();
    assert!(matches!(
        auth::login_jellyfin_user(&state, None, &headers, bad, "device-one", family).await,
        Err(super::error::ApiError::Unauthorized)
    ));
    extract::authenticate_compatibility_token(&state, &first.token)
        .await
        .expect("failed password preserves old login");
    // A compatibility login is not a native bearer.
    assert!(matches!(
        extract::authenticate_user_token(&state, &first.token).await,
        Err(super::error::ApiError::Unauthorized)
    ));
    assert!(matches!(
        extract::authenticate_compatibility_token(&state, &native).await,
        Err(super::error::ApiError::Unauthorized)
    ));
    let next = auth::login_jellyfin_user(&state, None, &headers, request(), "device-one", family)
        .await
        .expect("replacement login");
    assert!(
        extract::authenticate_compatibility_token(&state, &first.token)
            .await
            .is_err()
    );
    assert_eq!(
        extract::authenticate_user_token(&state, &native)
            .await
            .expect("native token")
            .id,
        first.user.id
    );
    for token in [&other.token, &android.token, &next.token] {
        assert_eq!(
            extract::authenticate_compatibility_token(&state, token)
                .await
                .expect("unrelated or fresh compatibility token")
                .id,
            first.user.id
        );
    }
    let tokens = state
        .store
        .list_tokens_for_user(first.user.id)
        .await
        .expect("token inventory");
    assert_eq!(
        tokens.len(),
        4,
        "replacement creates no orphan native tokens"
    );
    let mut oversized = request();
    oversized.password = "x".repeat(auth::MAX_PASSWORD_BYTES + 1);
    assert!(matches!(
        auth::login_jellyfin_user(&state, None, &headers, oversized, "device-one", family).await,
        Err(super::error::ApiError::BadRequest(_))
    ));
    assert!(matches!(
        auth::login_jellyfin_user(&state, None, &headers, request(), "", family).await,
        Err(super::error::ApiError::BadRequest(_))
    ));
    extract::authenticate_compatibility_token(&state, &next.token)
        .await
        .expect("validation refusals preserve current login");
}

async fn login_device(app: &Router, device: &str) -> String {
    let (status, body) = call(
        app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "paul", "password": "supersecret", "device": device }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["token"].as_str().expect("token").to_owned()
}

const EXPIRY_DAY: i64 = 86_400;

/// The distinct refusal clients land on their sign-in screen with, the
/// devices list that says when each device goes, and the revocation that
/// still works beside it.
#[tokio::test]
async fn an_idle_sign_in_is_refused_as_session_expired_and_the_devices_list_says_when() {
    let (app, state, fixture) = test_app_with_fixture_store();
    let admin = setup_admin(&app).await;
    let tv = login_device(&app, "Living room").await;
    let now = users::unix_now();
    // The upgrade took effect 200 days ago; the default is on, 90 days.
    users::start_token_expiry_clock(state.store.as_ref(), now - 200 * EXPIRY_DAY)
        .await
        .expect("start the clock");
    let tv_digest = plurx_core::auth::hash_token(&tv);
    assert!(fixture
        .fixture_set_token_last_seen(&tv_digest, now - 91 * EXPIRY_DAY)
        .await
        .expect("age the living-room box"));

    let (status, body) = call(&app, get("/api/v1/me", Some(&tv))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "session_expired");
    assert_eq!(body["idle_days"], 90);
    assert!(body["message"]
        .as_str()
        .unwrap_or_default()
        .contains("90 days of inactivity"));
    // Every authenticated route refuses it the same way, including the
    // query-credential form media URLs use.
    let (status, body) = call(&app, get(&format!("/api/v1/libraries?token={tv}"), None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "session_expired");
    // The device in use is untouched.
    assert_eq!(
        call(&app, get("/api/v1/me", Some(&admin))).await.0,
        StatusCode::OK
    );

    let (status, devices) = call(&app, get("/api/v1/me/devices", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{devices}");
    let devices = devices.as_array().expect("device array");
    let tv_row = devices
        .iter()
        .find(|row| row["device"] == "Living room")
        .expect("tv row");
    assert_eq!(tv_row["expired"], true);
    assert_eq!(
        tv_row["expires_at"].as_i64(),
        Some(now - 91 * EXPIRY_DAY + 90 * EXPIRY_DAY)
    );
    let admin_row = devices
        .iter()
        .find(|row| row["device"] != "Living room")
        .expect("admin row");
    assert_eq!(admin_row["expired"], false);
    assert!(admin_row["expires_at"].as_i64().expect("expiry") >= now + 89 * EXPIRY_DAY);

    // Revoking the expired device still goes through the fence.
    let (status, body) = call(
        &app,
        delete(
            &format!(
                "/api/v1/me/devices/{}",
                tv_row["token_hash_prefix"].as_str().expect("prefix")
            ),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(&app, get("/api/v1/me", Some(&tv))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body["code"],
        Value::Null,
        "a revoked token is not an expired one"
    );
}

/// Settings → Users owns the option: off never expires, switching it back
/// on restarts every device's clock instead of signing anyone out, and the
/// window is bounded.
#[tokio::test]
async fn sign_in_expiry_settings_round_trip_and_enabling_signs_nobody_out() {
    let (app, state, fixture) = test_app_with_fixture_store();
    let admin = setup_admin(&app).await;
    let tv = login_device(&app, "Living room").await;
    let tv_digest = plurx_core::auth::hash_token(&tv);
    let now = users::unix_now();
    users::start_token_expiry_clock(state.store.as_ref(), now - 400 * EXPIRY_DAY)
        .await
        .expect("start the clock");

    let (status, settings) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["auth_token_expiry"], true, "on by default");
    assert_eq!(settings["auth_token_idle_days"], 90);
    assert_eq!(
        settings["auth_token_expiry_since"].as_i64(),
        Some(now - 400 * EXPIRY_DAY)
    );

    fixture
        .fixture_set_token_last_seen(&tv_digest, now - 150 * EXPIRY_DAY)
        .await
        .expect("age");
    assert_eq!(
        call(&app, get("/api/v1/me", Some(&tv))).await.0,
        StatusCode::UNAUTHORIZED
    );

    // Off: today's non-expiring behaviour.
    let (status, settings) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "auth_token_expiry": false }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["auth_token_expiry"], false);
    assert_eq!(
        call(&app, get("/api/v1/me", Some(&tv))).await.0,
        StatusCode::OK
    );
    let (_, devices) = call(&app, get("/api/v1/me/devices", Some(&admin))).await;
    assert!(devices
        .as_array()
        .expect("device array")
        .iter()
        .all(|row| row["expires_at"].is_null() && row["expired"] == false));

    // Back on: the clock restarts now, so a device idle for 150 days is
    // not signed out by the switch itself.
    fixture
        .fixture_set_token_last_seen(&tv_digest, now - 150 * EXPIRY_DAY)
        .await
        .expect("age");
    let (status, settings) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "auth_token_expiry": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert!(settings["auth_token_expiry_since"].as_i64().expect("since") >= now);
    assert_eq!(
        call(&app, get("/api/v1/me", Some(&tv))).await.0,
        StatusCode::OK
    );
    // On -> on does not keep pushing the clock back.
    let since = settings["auth_token_expiry_since"].clone();
    let (_, settings) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "auth_token_expiry": true }),
        ),
    )
    .await;
    assert_eq!(settings["auth_token_expiry_since"], since);

    for days in [0, -1, 3_651] {
        let (status, body) = call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                json!({ "auth_token_idle_days": days }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{days}: {body}");
    }
    let (status, settings) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "auth_token_idle_days": 30 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["auth_token_idle_days"], 30);
}

/// The first start of a build with the option records when expiry took
/// effect; every later start, on any node, keeps that first value.
#[tokio::test]
async fn the_sign_in_expiry_clock_is_started_once() {
    let (_, state) = test_app_with_state();
    assert_eq!(
        users::start_token_expiry_clock(state.store.as_ref(), 1_000)
            .await
            .expect("first start"),
        1_000
    );
    assert_eq!(
        users::start_token_expiry_clock(state.store.as_ref(), 9_000)
            .await
            .expect("restart"),
        1_000,
        "a restart must not push every device's clock forward again"
    );
}

#[tokio::test]
async fn device_inventory_and_fenced_revocation_cover_self_and_admin_routes() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let (status, second_login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "paul", "password": "supersecret", "device": "Living room" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second_login}");
    let second = second_login["token"].as_str().expect("second token");

    let (status, devices) = call(&app, get("/api/v1/me/devices", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{devices}");
    let devices = devices.as_array().expect("device array");
    assert_eq!(devices.len(), 2);
    assert!(devices.iter().all(|row| {
        row["token_hash_prefix"]
            .as_str()
            .is_some_and(|prefix| prefix.len() == 8)
    }));
    assert!(!format!("{devices:?}").contains(second));
    let current_prefix = plurx_core::auth::hash_token(&admin)
        .chars()
        .take(8)
        .collect::<String>();
    let current = devices
        .iter()
        .find(|row| row["token_hash_prefix"] == current_prefix)
        .expect("current device");
    let (status, body) = call(
        &app,
        delete(
            &format!(
                "/api/v1/me/devices/{}",
                current["token_hash_prefix"].as_str().expect("prefix")
            ),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"]
        .as_str()
        .unwrap_or_default()
        .contains("logout"));

    let other = devices
        .iter()
        .find(|row| row["token_hash_prefix"] != current_prefix)
        .expect("other device");
    let (status, body) = call(
        &app,
        delete(
            &format!(
                "/api/v1/me/devices/{}",
                other["token_hash_prefix"].as_str().expect("prefix")
            ),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        call(&app, get("/api/v1/me", Some(second))).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, get("/api/v1/me", Some(&admin))).await.0,
        StatusCode::OK
    );

    let (status, user) = call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({ "username": "kid", "password": "longenough" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{user}");
    let user_id = user["id"].as_i64().expect("user id");
    let (status, kid_login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "kid", "password": "longenough", "device": "Tablet" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{kid_login}");
    let kid = kid_login["token"].as_str().expect("kid token");
    let (status, kid_devices) = call(
        &app,
        get(&format!("/api/v1/users/{user_id}/devices"), Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{kid_devices}");
    let prefix = kid_devices[0]["token_hash_prefix"]
        .as_str()
        .expect("kid prefix");
    let (status, body) = call(
        &app,
        delete(
            &format!("/api/v1/users/{user_id}/devices/{prefix}"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        call(&app, get("/api/v1/me", Some(kid))).await.0,
        StatusCode::UNAUTHORIZED
    );
}

/// The Settings→login-page bounce, as a request pair.
///
/// `/cluster/status` is guarded by the Store-free proof cache. When the
/// cluster has not finished activating the credential-revocation protocol
/// that cache is fenced closed on every node and holds nothing at all, and
/// the guard used to read that emptiness as a verdict on the caller: it
/// answered 401, the web client answered a 401 by ending the session, and
/// an administrator whose Settings page remembered the Cluster section was
/// thrown at the login screen on every attempt — with a valid credential,
/// over a fault in the cluster they were opening the page to look at.
///
/// Three callers, three different answers, and only one of them is 401.
#[tokio::test]
async fn a_closed_recovery_proof_refuses_by_condition_never_by_credential() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({ "username": "viewer", "password": "longenough" }),
        ),
    )
    .await;
    let (_, login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "viewer", "password": "longenough" }),
        ),
    )
    .await;
    let viewer = login["token"].as_str().expect("viewer token").to_owned();

    // Close the cache the way the fleet closed it: the protocol readiness
    // projection answered false, which clears every proof and refuses to
    // publish another.
    state
        .cache_only_admin_proofs
        .set_cluster_revocation_capability_ready(false);

    let (status, body) = call(&app, get("/api/v1/cluster/status", Some(&admin))).await;
    assert_ne!(
        status,
        StatusCode::UNAUTHORIZED,
        "a closed proof cache is this node's condition, not a bad credential — \
             answering 401 is what ended the operator's session: {body}"
    );
    assert_ne!(
        status,
        StatusCode::FORBIDDEN,
        "the Store still knows this admin: {body}"
    );
    // Past the guard and inside the handler: this standalone test state has
    // no committed roster to report, and that refusal — the handler's own,
    // named — is the proof the request was authorized.
    assert_eq!(
        body["code"], "cluster_roster_unavailable",
        "the recovery read reached its handler: {body}"
    );

    let (status, _) = call(&app, get("/api/v1/cluster/status", Some(&viewer))).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a viewer is refused for who they are, and that is not a session-ending answer"
    );

    let (status, _) = call(&app, get("/api/v1/cluster/status", Some("not-a-token"))).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "only a credential the Store has no row for is unauthorized"
    );

    // The support bundle carries the same guard and must answer the same
    // way; it is the other half of what an operator reaches for here.
    let (status, body) = call(&app, get("/api/v1/cluster/support-bundle", Some(&admin))).await;
    assert_ne!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_ne!(status, StatusCode::FORBIDDEN, "{body}");
}

#[tokio::test]
async fn auth_is_required_and_admin_enforced() {
    let app = test_app();
    // No token → 401.
    let (status, _) = call(&app, get("/api/v1/libraries", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let admin = setup_admin(&app).await;
    // Admin can create a library (validation still applies).
    let (status, _) = call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "Movies", "kind": "movies", "paths": ["/tmp/none"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Bad kind → 400.
    let (status, _) = call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "X", "kind": "bogus", "paths": ["/tmp/none"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Empty paths → 400.
    let (status, _) = call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "Y", "kind": "movies", "paths": [] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

fn put(uri: &str, token: Option<&str>, body: Value) -> Request<Body> {
    let mut b = Request::builder()
        .method("PUT")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    b.body(Body::from(body.to_string())).expect("req")
}

fn delete(uri: &str, token: Option<&str>) -> Request<Body> {
    let mut b = Request::builder().method("DELETE").uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    b.body(Body::empty()).expect("req")
}

fn delete_json(uri: &str, token: Option<&str>, body: Value) -> Request<Body> {
    let mut b = Request::builder()
        .method("DELETE")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    b.body(Body::from(body.to_string())).expect("req")
}

#[tokio::test]
async fn durable_library_activity_distinguishes_queued_from_remote_execution() {
    use plurx_core::domain::{LibraryKind, NewLibrary};
    use plurx_core::store::background_jobs::{ClaimJob, ClaimOutcome, JobKind};
    use plurx_core::store::background_jobs_library::LibraryWorkQuery;

    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let root = crate::test_tempdir().expect("library root");
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Recordings".into(),
            kind: LibraryKind::Recordings,
            paths: vec![root.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    assert!(state.jobs.trigger_scan(library.id).await);
    let statuses = state.jobs.all_statuses().await;
    assert_eq!(statuses[&library.id].phase.as_deref(), Some("queued"));
    let (status, activities) = call(&app, get("/api/v1/activity", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(activities
        .as_array()
        .expect("activities")
        .iter()
        .any(|a| a["label"] == "Queued scan for Recordings · waiting for a worker"));
    assert!(!activities.to_string().contains("Scanning Recordings"));
    let (status, detail) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["clustered"], false);
    assert!(detail.get("activity_nodes").is_none());
    let (status, queued) = call(&app, get("/api/v1/cluster/jobs?state=queued", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(queued["jobs"][0]["library_id"], library.id);

    let record = state
        .store
        .library_work_requests(LibraryWorkQuery {
            pending_only: true,
            limit: 1,
            ..Default::default()
        })
        .await
        .expect("request")
        .remove(0);
    let job = state
        .store
        .background_job(&record.job_id)
        .await
        .expect("read")
        .expect("job");
    let now_ms = crate::state::clock_ms();
    let claim = state
        .store
        .claim_job(ClaimJob {
            job_id: job.id,
            expected_revision: job.revision,
            node_id: "remote-worker".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::LibraryScan,
            payload_version: 1,
            now_ms,
            dispatched_at_ms: now_ms,
        })
        .await
        .expect("remote claim");
    assert!(matches!(claim, ClaimOutcome::Claimed { .. }), "{claim:?}");
    // This observer has no local scanner. It must use replicated job state.
    let statuses = state.jobs.all_statuses().await;
    assert!(statuses[&library.id].running);
    assert_eq!(statuses[&library.id].phase.as_deref(), Some("scanning"));
    let (status, activities) = call(&app, get("/api/v1/activity", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(activities
        .as_array()
        .expect("activities")
        .iter()
        .any(|a| a["label"] == "Scanning Recordings"));
    assert!(!activities.to_string().contains("waiting for a worker"));
}

#[tokio::test]
async fn durable_job_api_is_admin_only_redacts_ownership_and_cancels_idempotently() {
    use plurx_core::store::background_jobs::{
        ClaimJob, EnqueueJob, JobKind, JobPayload, JobRequest,
    };
    let (app, state) = test_app_with_state();
    let (status, _) = call(&app, get("/api/v1/cluster/jobs", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let admin = setup_admin(&app).await;
    let (status, _) = call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({"username":"viewer", "password":"longenough"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({"username":"viewer", "password":"longenough"}),
        ),
    )
    .await;
    let viewer = login["token"].as_str().expect("viewer session");
    let id = uuid::Uuid::new_v4().to_string();
    let detail = format!("/api/v1/cluster/jobs/{id}");
    let cancel = format!("{detail}/cancel");
    let retry = format!("{detail}/retry");
    for path in ["/api/v1/cluster/jobs", &detail] {
        let (status, _) = call(&app, get(path, Some(viewer))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let (status, _) = call(&app, post(&cancel, Some(viewer), json!({}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &app,
        post(
            &retry,
            Some(viewer),
            json!({"request_id":uuid::Uuid::new_v4().to_string()}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let now_ms = crate::state::clock_ms();
    state
        .store
        .enqueue_job(EnqueueJob {
            id: id.clone(),
            payload: JobPayload::LibraryScan {
                library_id: 1,
                generation: "private-source-marker".into(),
            },
            dedupe_key: "api-job".into(),
            priority: 1,
            not_before_ms: now_ms,
            now_ms,
            request: JobRequest {
                scope: "internal:api-test".into(),
                request_id: id.clone(),
                request_digest: "a".repeat(64),
                consumer_kind: "scan".into(),
                consumer_ref: "private-consumer-marker".into(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("enqueue");
    let boot = uuid::Uuid::new_v4().to_string();
    let claim = uuid::Uuid::new_v4().to_string();
    state
        .store
        .claim_job(ClaimJob {
            job_id: id.clone(),
            expected_revision: 0,
            node_id: "node-a".into(),
            boot_id: boot.clone(),
            claim_id: claim.clone(),
            kind: JobKind::LibraryScan,
            payload_version: 1,
            now_ms,
            dispatched_at_ms: now_ms,
        })
        .await
        .expect("claim");
    let (status, body) = call(&app, get(&format!("{detail}?explain=true"), Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let predicates = &body["job"]["claim_predicates"];
    assert_eq!(predicates["evaluated"], true);
    assert_eq!(predicates["first_block"], "state");
    assert_eq!(predicates["node_id"], state.node_id.as_str());
    for path in ["/api/v1/cluster/jobs?state=running", &detail] {
        let (status, body) = call(&app, get(path, Some(&admin))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let encoded = body.to_string();
        for secret in [
            &boot,
            &claim,
            "private-source-marker",
            "private-consumer-marker",
        ] {
            assert!(
                !encoded.contains(secret),
                "operator projection leaked {secret}"
            );
        }
    }
    let (status, _) = call(
        &app,
        post(
            &retry,
            Some(&admin),
            json!({"request_id":uuid::Uuid::new_v4().to_string()}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    for _ in 0..2 {
        let (status, body) = call(&app, post(&cancel, Some(&admin), json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "cancelling");
    }
    let (status, _) = call(
        &app,
        get("/api/v1/cluster/jobs?cursor=invalid", Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn activity_job_controls_front_pin_pause_and_overview() {
    use plurx_core::store::background_jobs::{EnqueueJob, JobPayload, JobRequest};
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let id = uuid::Uuid::new_v4().to_string();
    let now_ms = crate::state::clock_ms();
    state
        .store
        .enqueue_job(EnqueueJob {
            id: id.clone(),
            payload: JobPayload::LibraryScan {
                library_id: 1,
                generation: id.clone(),
            },
            dedupe_key: id.clone(),
            priority: 1,
            not_before_ms: now_ms,
            now_ms,
            request: JobRequest {
                scope: "internal:activity-test".into(),
                request_id: id.clone(),
                request_digest: "a".repeat(64),
                consumer_kind: "scan".into(),
                consumer_ref: "activity".into(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("enqueue");
    let jobs = format!("/api/v1/cluster/jobs/{id}");
    let (status, body) = call(
        &app,
        post(&format!("{jobs}/front"), Some(&admin), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["front"], true);
    let (status, body) = call(
        &app,
        post(
            &format!("{jobs}/run-on"),
            Some(&admin),
            json!({"node_id": "not-a-member"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, body) = call(
        &app,
        post(
            &format!("{jobs}/run-on"),
            Some(&admin),
            json!({"node_id": state.node_id}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["outcome"], "pinned");
    let (status, body) = call(
        &app,
        get(
            "/api/v1/cluster/jobs?state=queued&group=library&by=discovery",
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 1);
    let row = &body["jobs"][0];
    assert_eq!(
        (
            &row["group"],
            &row["front"],
            &row["position"],
            &row["blocked"]
        ),
        (&json!("library"), &json!(true), &json!(1), &json!(false))
    );
    assert_eq!(row["target_node_id"], state.node_id.as_str());
    let (status, _) = call(
        &app,
        post(
            "/api/v1/cluster/jobs/pause",
            Some(&admin),
            json!({"group": "bogus", "paused": true}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = call(
        &app,
        post(
            "/api/v1/cluster/jobs/pause",
            Some(&admin),
            json!({"group": "library", "paused": true}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, overview) = call(&app, get("/api/v1/cluster/jobs/overview", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{overview}");
    assert_eq!(overview["paused_all"], false);
    let library = overview["groups"]
        .as_array()
        .expect("groups")
        .iter()
        .find(|group| group["id"] == "library")
        .expect("library group")
        .clone();
    assert_eq!(
        (&library["queued"], &library["paused"]),
        (&json!(1), &json!(true))
    );
    assert_eq!(library["eta_ms"], Value::Null);
    assert_eq!(overview["churn"]["window_ms"], 300_000);
    assert_eq!(overview["oldest_queued_ms"]["library"], now_ms);
    assert_eq!(
        overview["nodes"][state.node_id.as_str()],
        json!({"running": 0, "queued_pinned": 1}),
        "per-node counts: {overview}"
    );
    // Unpinning hands the job back to every node.
    let (status, body) = call(
        &app,
        post(
            &format!("{jobs}/run-on"),
            Some(&admin),
            json!({"node_id": null}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["outcome"], "unpinned");
    let (_, overview) = call(&app, get("/api/v1/cluster/jobs/overview", Some(&admin))).await;
    assert_eq!(overview["nodes"], json!({}), "nothing pinned: {overview}");
    let (status, body) = call(
        &app,
        post(
            "/api/v1/cluster/jobs/retry-cause",
            Some(&admin),
            json!({"group": "library", "code": "boom"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!((&body["retried"], &body["skipped"]), (&json!(0), &json!(0)));
}

/// A failed `fragment_index_build` job for `file` under the pipeline its
/// administrator retry would use now, failed with `worker_failed`.
async fn failed_fragment_build(
    state: &AppState,
    file: &plurx_core::domain::MediaFile,
    pipeline_digest: String,
) -> String {
    use plurx_core::store::background_jobs::{
        ClaimJob, ClaimOutcome, EnqueueJob, JobKind, JobPayload, JobRequest, JobSettlement,
        SettleJob,
    };
    let id = uuid::Uuid::new_v4().to_string();
    let now_ms = crate::state::clock_ms();
    state
        .store
        .enqueue_job(EnqueueJob {
            id: id.clone(),
            payload: JobPayload::FragmentIndexBuild {
                file_id: file.id,
                source_generation: format!("source:{}", file.id),
                source_size: file.size,
                source_mtime: file.mtime,
                source_sha256: "d".repeat(64),
                cache_key: "c".repeat(64),
                pipeline_digest,
            },
            dedupe_key: id.clone(),
            priority: 1,
            not_before_ms: now_ms,
            now_ms,
            request: JobRequest {
                scope: "internal:activity-test".into(),
                request_id: id.clone(),
                request_digest: "b".repeat(64),
                consumer_kind: "analysis".into(),
                consumer_ref: "analysis:test".into(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("enqueue");
    let job = state
        .store
        .background_job(&id)
        .await
        .expect("read")
        .expect("job");
    let ClaimOutcome::Claimed { job } = state
        .store
        .claim_job(ClaimJob {
            job_id: id.clone(),
            expected_revision: job.revision,
            node_id: state.node_id.clone(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::FragmentIndexBuild,
            payload_version: 1,
            now_ms,
            dispatched_at_ms: now_ms,
        })
        .await
        .expect("claim")
    else {
        panic!("claimable");
    };
    assert!(state
        .store
        .settle_job(SettleJob {
            token: job.token.expect("running"),
            now_ms: now_ms + 1,
            settlement: JobSettlement::Fail {
                error_code: "worker_failed".into(),
            },
        })
        .await
        .expect("fail"));
    id
}

fn overview_group<'a>(overview: &'a Value, id: &str) -> &'a Value {
    overview["groups"]
        .as_array()
        .expect("groups")
        .iter()
        .find(|group| group["id"] == id)
        .expect("group")
}

fn overview_cause<'a>(overview: &'a Value, group: &str, code: &str) -> Option<&'a Value> {
    overview["causes"]
        .as_array()
        .expect("causes")
        .iter()
        .find(|cause| cause["group"] == group && cause["code"] == code)
}

/// AC-5: "Retry all" on a `fragment_index_build` cause really retries (an
/// analysis request per failure), the rows and the detail then say a retry is
/// queued, the cause has nothing left to retry, and a second call acts on
/// none. The analysis group is paused so the retries stay queued while read,
/// and its ETA is left out while it is paused.
#[tokio::test]
async fn retry_cause_retries_failed_analysis_builds_once() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let file = state
        .store
        .get_file(seeded.file)
        .await
        .expect("read file")
        .expect("file");
    let engine = crate::ffmpeg::fragment_index_engine_digest().await;
    let identities = crate::state::fragment_index_video_identity_options(
        state.store.as_ref(),
        &file,
        state.transcode.dv_strippable(),
        state.transcode.dv_convert_enabled().await,
    )
    .await
    .expect("identities");
    assert_eq!(identities.len(), 1, "one copy-video identity");
    let digest = crate::fragment_index_cluster::pipeline_digest(&file, &engine, identities[0].0);
    let failed = failed_fragment_build(&state, &file, digest).await;
    let (status, body) = call(
        &app,
        post(
            "/api/v1/cluster/jobs/pause",
            Some(&admin),
            json!({"group": "analysis", "paused": true}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, overview) = call(&app, get("/api/v1/cluster/jobs/overview", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{overview}");
    let cause = overview_cause(&overview, "analysis", "worker_failed").expect("cause");
    assert_eq!(
        (&cause["count"], &cause["retry_count"], &cause["kind"]),
        (&json!(1), &json!(1), &json!("fragment_index_build"))
    );
    let analysis = overview_group(&overview, "analysis");
    assert_eq!(analysis["state"], "paused");
    assert_eq!(analysis["drainable"], true);
    assert_eq!(analysis["eta_ms"], Value::Null, "no ETA while paused");
    assert_eq!(overview["state_all"], "running");

    let retry_cause = || {
        post(
            "/api/v1/cluster/jobs/retry-cause",
            Some(&admin),
            json!({"group": "analysis", "code": "worker_failed"}),
        )
    };
    let (status, body) = call(&app, retry_cause()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (&body["retried"], &body["skipped"], &body["more"]),
        (&json!(1), &json!(0), &json!(false)),
        "{body}"
    );
    let (status, list) = call(
        &app,
        get(
            "/api/v1/cluster/jobs?state=failed&error_code=worker_failed",
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["jobs"][0]["id"], failed.as_str(), "{list}");
    assert_eq!(list["jobs"][0]["retry"]["state"], "queued", "{list}");
    let (status, detail) = call(
        &app,
        get(&format!("/api/v1/cluster/jobs/{failed}"), Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["job"]["retry"]["state"], "queued", "{detail}");
    let (_, overview) = call(&app, get("/api/v1/cluster/jobs/overview", Some(&admin))).await;
    let cause = overview_cause(&overview, "analysis", "worker_failed").expect("cause");
    assert_eq!(
        (&cause["count"], &cause["retry_count"], &cause["retryable"]),
        (&json!(1), &json!(0), &json!(false)),
        "being retried: {cause}"
    );

    let (status, body) = call(&app, retry_cause()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (&body["retried"], &body["existing"], &body["skipped"]),
        (&json!(0), &json!(0), &json!(0)),
        "a second call acts on none: {body}"
    );
    assert_eq!(
        state
            .store
            .analysis_requests(10)
            .await
            .expect("requests")
            .len(),
        1,
        "one retry request"
    );
}

/// A failed analysis request that never had a job is counted in the
/// analysis causes and retried by the cause retry; a second call acts on
/// none.
#[tokio::test]
async fn retry_cause_reopens_request_only_analysis_failures() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let file = state
        .store
        .get_file(seeded.file)
        .await
        .expect("read file")
        .expect("file");
    let now_ms = crate::state::clock_ms();
    let request = state
        .store
        .enqueue_analysis_request(&plurx_core::store::NewAnalysisRequest {
            request_id: uuid::Uuid::new_v4().to_string(),
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            component: "skip_markers".into(),
            pipeline_version: "test-pipeline".into(),
            video_identity: String::new(),
            requested_generation: "test-generation".into(),
            priority: "normal".into(),
            trigger: "admin".into(),
            force_rebuild: false,
            target_node_id: String::new(),
            not_before_ms: now_ms,
            created_at_ms: now_ms,
        })
        .await
        .expect("request");
    let claimed = state
        .store
        .claim_analysis_request(&state.node_id, now_ms + 1, now_ms + 30_000)
        .await
        .expect("claim")
        .expect("claimed");
    assert_eq!(claimed.request_id, request.request_id);
    assert!(state
        .store
        .fail_analysis_request(
            &claimed.request_id,
            &state.node_id,
            claimed.fence,
            "source_unavailable",
            now_ms + 2,
        )
        .await
        .expect("fail"));
    // Hold the lane so the retry stays queued.
    state
        .store
        .put_setting(
            &plurx_core::store::background_jobs::job_pause_key(Some("analysis")),
            "true",
        )
        .await
        .expect("pause");

    let (_, overview) = call(&app, get("/api/v1/cluster/jobs/overview", Some(&admin))).await;
    let cause = overview_cause(&overview, "analysis", "source_unavailable").expect("cause");
    assert_eq!(
        (
            &cause["count"],
            &cause["retry_count"],
            &cause["request_only"],
            &cause["kind"]
        ),
        (&json!(1), &json!(1), &json!(1), &json!("skip_markers")),
        "{cause}"
    );
    let retry_cause = || {
        post(
            "/api/v1/cluster/jobs/retry-cause",
            Some(&admin),
            json!({"group": "analysis", "code": "source_unavailable"}),
        )
    };
    let (status, body) = call(&app, retry_cause()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["retried"], 1, "{body}");
    let (_, overview) = call(&app, get("/api/v1/cluster/jobs/overview", Some(&admin))).await;
    let cause = overview_cause(&overview, "analysis", "source_unavailable").expect("cause");
    assert_eq!(cause["retry_count"], 0, "{cause}");
    let (status, body) = call(&app, retry_cause()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["retried"], 0, "a second call acts on none: {body}");
}

/// A cause retry stopped by its cap hands back a cursor, and the next call
/// goes on past the failures already acted on, so failures that can never
/// be retried (their source changed) do not hold back the one behind them.
/// `more` is true only while a next failure exists.
#[tokio::test]
async fn retry_cause_cursor_goes_past_failures_that_cannot_be_retried() {
    let (_app, state) = test_state();
    let seeded = seed_content(&state).await;
    let file = state
        .store
        .get_file(seeded.file)
        .await
        .expect("read file")
        .expect("file");
    let engine = crate::ffmpeg::fragment_index_engine_digest().await;
    let identities = crate::state::fragment_index_video_identity_options(
        state.store.as_ref(),
        &file,
        state.transcode.dv_strippable(),
        state.transcode.dv_convert_enabled().await,
    )
    .await
    .expect("identities");
    let digest = crate::fragment_index_cluster::pipeline_digest(&file, &engine, identities[0].0);
    // Two failures of another file under a pipeline that no longer exists:
    // always skipped.
    let other_path = file.path.with_file_name("Heat-extras.mp4");
    let other_id = state
        .store
        .upsert_file(
            seeded.movie,
            &other_path.to_string_lossy(),
            file.size,
            file.mtime,
            &Default::default(),
        )
        .await
        .expect("other file");
    let other = state
        .store
        .get_file(other_id)
        .await
        .expect("read other")
        .expect("other");
    for _ in 0..2 {
        failed_fragment_build(&state, &other, "a".repeat(64)).await;
    }
    failed_fragment_build(&state, &file, digest).await;
    state
        .store
        .put_setting(
            &plurx_core::store::background_jobs::job_pause_key(Some("analysis")),
            "true",
        )
        .await
        .expect("hold the retry queued");

    let (mut cursor, mut calls, mut retried, mut skipped) = (Value::Null, 0, 0, 0);
    loop {
        calls += 1;
        assert!(calls <= 3, "each call goes on where the last one stopped");
        let body: super::background_jobs::RetryCauseBody = serde_json::from_value(
            json!({"group": "analysis", "code": "worker_failed", "cursor": cursor.clone()}),
        )
        .expect("body");
        let reply = super::background_jobs::retry_cause_up_to(&state, 1, &body, 1)
            .await
            .expect("retry cause");
        assert_eq!(
            reply["retried"].as_u64().unwrap_or(0) + reply["skipped"].as_u64().unwrap_or(0),
            1,
            "one failure per call: {reply}"
        );
        retried += reply["retried"].as_u64().unwrap_or(0);
        skipped += reply["skipped"].as_u64().unwrap_or(0);
        if reply["more"] == false {
            assert_eq!(reply["cursor"], Value::Null, "{reply}");
            break;
        }
        assert!(reply["cursor"].is_string(), "{reply}");
        cursor = reply["cursor"].clone();
    }
    assert_eq!((calls, retried, skipped), (3, 1, 2));
    let body: super::background_jobs::RetryCauseBody = serde_json::from_value(
        json!({"group": "analysis", "code": "worker_failed", "cursor": "x"}),
    )
    .expect("body");
    assert!(matches!(
        super::background_jobs::retry_cause_up_to(&state, 1, &body, 1).await,
        Err(super::error::ApiError::BadRequest(_))
    ));
}

/// Pause and drain of one scope are one switch: whichever request lands
/// last wins, and the two are never both on or (after both requests) both
/// off.
#[tokio::test]
async fn pause_and_drain_of_one_scope_stay_exclusive() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    for _ in 0..8 {
        let pause = call(
            &app,
            post(
                "/api/v1/cluster/jobs/pause",
                Some(&admin),
                json!({"group": "analysis", "paused": true}),
            ),
        );
        let drain = call(
            &app,
            post(
                "/api/v1/cluster/jobs/drain",
                Some(&admin),
                json!({"group": "analysis", "draining": true}),
            ),
        );
        let ((paused, _), (drained, _)) = tokio::join!(pause, drain);
        assert_eq!((paused, drained), (StatusCode::OK, StatusCode::OK));
        let keys = [
            plurx_core::store::background_jobs::job_pause_key(Some("analysis")),
            plurx_core::store::background_jobs::job_drain_key(Some("analysis")),
        ];
        let settings = state
            .store
            .get_settings(&[keys[0].as_str(), keys[1].as_str()])
            .await
            .expect("settings");
        let on = keys
            .iter()
            .filter(|key| {
                settings
                    .get(key.as_str())
                    .is_some_and(|value| value == "true")
            })
            .count();
        assert_eq!(on, 1, "exactly one of pause and drain: {settings:?}");
    }
}

/// Drain: new analysis work is declined with `group_draining` (a request,
/// a single retry and a cause retry) while work already queued is still
/// claimed; pausing clears the drain.
#[tokio::test]
async fn a_draining_group_declines_new_work_while_its_queue_is_claimed() {
    use plurx_core::store::background_jobs::{
        ClaimJob, ClaimOutcome, EnqueueJob, JobKind, JobPayload, JobRequest,
    };
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let file = state
        .store
        .get_file(seeded.file)
        .await
        .expect("read file")
        .expect("file");
    let id = uuid::Uuid::new_v4().to_string();
    let now_ms = crate::state::clock_ms();
    state
        .store
        .enqueue_job(EnqueueJob {
            id: id.clone(),
            payload: JobPayload::FragmentIndexBuild {
                file_id: file.id,
                source_generation: format!("source:{}", file.id),
                source_size: file.size,
                source_mtime: file.mtime,
                source_sha256: "d".repeat(64),
                cache_key: "c".repeat(64),
                pipeline_digest: "a".repeat(64),
            },
            dedupe_key: id.clone(),
            priority: 1,
            not_before_ms: now_ms,
            now_ms,
            request: JobRequest {
                scope: "internal:activity-test".into(),
                request_id: id.clone(),
                request_digest: "b".repeat(64),
                consumer_kind: "analysis".into(),
                consumer_ref: "analysis:test".into(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("queued before the drain");

    let (status, body) = call(
        &app,
        post(
            "/api/v1/cluster/jobs/drain",
            Some(&admin),
            json!({"group": "analysis", "draining": true}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, overview) = call(&app, get("/api/v1/cluster/jobs/overview", Some(&admin))).await;
    assert_eq!(overview_group(&overview, "analysis")["state"], "draining");

    let (status, body) = call(
        &app,
        post(
            &format!("/api/v1/files/{}/analysis", seeded.file),
            Some(&admin),
            json!({ "force": false, "components": ["fragment_index"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "group_draining", "{body}");
    let (status, body) = call(
        &app,
        post(
            "/api/v1/cluster/jobs/retry-cause",
            Some(&admin),
            json!({"group": "analysis", "code": "worker_failed"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "group_draining", "{body}");

    let job = state
        .store
        .background_job(&id)
        .await
        .expect("read")
        .expect("job");
    assert!(matches!(
        state
            .store
            .claim_job(ClaimJob {
                job_id: id.clone(),
                expected_revision: job.revision,
                node_id: state.node_id.clone(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::FragmentIndexBuild,
                payload_version: 1,
                now_ms: now_ms + 1,
                dispatched_at_ms: now_ms + 1,
            })
            .await
            .expect("claim"),
        ClaimOutcome::Claimed { .. }
    ));

    // Pause is the stronger hold and replaces the drain.
    let (status, body) = call(
        &app,
        post(
            "/api/v1/cluster/jobs/pause",
            Some(&admin),
            json!({"group": "analysis", "paused": true}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, overview) = call(&app, get("/api/v1/cluster/jobs/overview", Some(&admin))).await;
    assert_eq!(overview_group(&overview, "analysis")["state"], "paused");
    assert_eq!(
        state
            .store
            .get_setting(&plurx_core::store::background_jobs::job_drain_key(Some(
                "analysis"
            )))
            .await
            .expect("drain key")
            .as_deref(),
        Some("false")
    );
}

/// The opened analysis row reads the build's bounded index diagnostic from
/// the admin job detail.
#[tokio::test]
async fn job_detail_carries_the_index_diagnostic() {
    use plurx_core::content_analysis::{IndexDiagnostic, IndexFailureCode};
    use plurx_core::store::background_jobs::{
        ClaimJob, ClaimOutcome, EnqueueJob, FragmentJobFailure, JobKind, JobPayload, JobRequest,
    };
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let id = uuid::Uuid::new_v4().to_string();
    let now_ms = crate::state::clock_ms();
    state
        .store
        .enqueue_job(EnqueueJob {
            id: id.clone(),
            payload: JobPayload::FragmentIndexBuild {
                file_id: 1,
                source_generation: "source:1".into(),
                source_size: 100,
                source_mtime: 1,
                source_sha256: "d".repeat(64),
                cache_key: "c".repeat(64),
                pipeline_digest: "a".repeat(64),
            },
            dedupe_key: id.clone(),
            priority: 1,
            not_before_ms: now_ms,
            now_ms,
            request: JobRequest {
                scope: "internal:activity-test".into(),
                request_id: id.clone(),
                request_digest: "b".repeat(64),
                consumer_kind: "analysis".into(),
                consumer_ref: "analysis:test".into(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("enqueue");
    let detail = format!("/api/v1/cluster/jobs/{id}");
    let (status, body) = call(&app, get(&detail, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["job"]["index_diagnostic"], Value::Null, "none yet");
    let job = state
        .store
        .background_job(&id)
        .await
        .expect("read")
        .expect("job");
    let ClaimOutcome::Claimed { job } = state
        .store
        .claim_job(ClaimJob {
            job_id: id.clone(),
            expected_revision: job.revision,
            node_id: state.node_id.clone(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::FragmentIndexBuild,
            payload_version: 1,
            now_ms,
            dispatched_at_ms: now_ms,
        })
        .await
        .expect("claim")
    else {
        panic!("claimable");
    };
    assert!(state
        .store
        .fail_fragment_job(FragmentJobFailure {
            token: job.token.expect("running"),
            code: IndexFailureCode::IndexBudgetExceeded,
            transient_allowlisted: false,
            diagnostic: IndexDiagnostic {
                selected_stream: Some(0),
                budget_ms: Some(60_000),
                stderr_tail: vec!["frame budget exceeded".into()],
                ..IndexDiagnostic::default()
            },
            now_ms: now_ms + 1,
        })
        .await
        .expect("fail"));
    let (status, body) = call(&app, get(&detail, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let diagnostic = &body["job"]["index_diagnostic"];
    assert_eq!(diagnostic["code"], "index_budget_exceeded", "{body}");
    assert_eq!(diagnostic["selected_stream"], 0);
    assert_eq!(diagnostic["budget_ms"], 60_000);
    assert_eq!(diagnostic["stderr_tail"], json!(["frame budget exceeded"]));
}

/// A standalone (SQLite) server has no node to hand its work to: intake
/// answers a typed 409 rather than a membership error.
#[tokio::test]
async fn intake_on_a_standalone_server_needs_a_cluster() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    for node_id in [state.node_id.clone(), "another-node".to_owned()] {
        let (status, body) = call(
            &app,
            post(
                &format!("/api/v1/cluster/nodes/{node_id}/intake"),
                Some(&admin),
                json!({"accepting": false}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "intake_needs_cluster", "{body}");
    }
}

#[tokio::test]
async fn preparation_status_is_viewer_readable_and_does_not_enqueue_work() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    let uri = format!("/api/v1/files/{}/preparation", seed.file);
    assert_eq!(
        call(&app, get(&uri, None)).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, _) = call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({"username":"viewer","password":"longenough"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({"username":"viewer","password":"longenough"}),
        ),
    )
    .await;
    let viewer = login["token"].as_str().expect("viewer token");
    let before = state
        .store
        .list_jobs(plurx_core::store::background_jobs::JobQuery {
            node_id: None,
            state: None,
            kind: None,
            after_id: None,
            limit: 100,
        })
        .await
        .expect("jobs")
        .jobs
        .len();
    let (status, result) = call(&app, get(&uri, Some(viewer))).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["file_id"], seed.file.to_string());
    assert_eq!(result["active"], false);
    assert!(result.get("subtitles").is_some());
    assert!(result.get("versions").is_some());
    assert!(result.get("path").is_none());
    assert_eq!(
        state
            .store
            .list_jobs(plurx_core::store::background_jobs::JobQuery {
                node_id: None,
                state: None,
                kind: None,
                after_id: None,
                limit: 100
            })
            .await
            .expect("jobs")
            .jobs
            .len(),
        before
    );
}

/// Any signed-in viewer may Prepare a Dolby Vision title; a repeat joins the
/// standing request, which the Picture row's state then reads. Files the
/// title scan does not read are refused with a typed reason.
#[tokio::test]
async fn enhancement_prepare_requests_once_then_joins_for_a_viewer() {
    use plurx_core::domain::{DolbyVisionFacts, ItemKind, NewItem, ProbeResult};
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    let movie = state
        .store
        .insert_item(&NewItem {
            library_id: seed.lib,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Profile 7 Prepare".into(),
            year: Some(2026),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("movie");
    let probe = ProbeResult {
        container: Some("mkv".into()),
        video_codec: Some("hevc".into()),
        dolby_vision: DolbyVisionFacts {
            profile: Some(7),
            el_present: Some(true),
            rpu_present: Some(true),
            ..Default::default()
        },
        raw_json: Some(r#"{"streams":[]}"#.into()),
        ..Default::default()
    };
    let file = state
        .store
        .upsert_file(movie, "/media/prepare/profile7.mkv", 8_000, 100, &probe)
        .await
        .expect("DV file");
    state
        .store
        .upsert_file(movie, "/media/prepare/profile7.mkv", 8_000, 100, &probe)
        .await
        .expect("fresh probe");
    let uri = format!("/api/v1/files/{file}/enhancements/prepare");
    assert_eq!(
        call(&app, post(&uri, None, json!({}))).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, _) = call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({"username":"viewer","password":"longenough"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({"username":"viewer","password":"longenough"}),
        ),
    )
    .await;
    let viewer = login["token"].as_str().expect("viewer token");
    let (status, requested) = call(&app, post(&uri, Some(viewer), json!({}))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{requested}");
    assert_eq!(requested["state"], "requested");
    assert_eq!(requested["file_id"], file.to_string());
    let expires = requested["expires_at_ms"].as_i64().expect("expiry");
    let (status, joined) = call(&app, post(&uri, Some(viewer), json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{joined}");
    assert_eq!(joined["state"], "joined");
    assert_eq!(joined["expires_at_ms"], expires);
    assert!(
        state
            .store
            .active_file_job(
                plurx_core::store::background_jobs::JobKind::DvTitleScan,
                file,
                8_000,
                100
            )
            .await
            .expect("jobs")
            .is_none(),
        "the request is a dispatch hint; the worker enqueues and claims"
    );

    let plain = format!("/api/v1/files/{}/enhancements/prepare", seed.file);
    let (status, refused) = call(&app, post(&plain, Some(viewer), json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "enhancement_not_applicable");
    assert_eq!(
        call(
            &app,
            post(
                "/api/v1/files/999999/enhancements/prepare",
                Some(viewer),
                json!({})
            )
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );

    // View job: the title scan's own stages, for any viewer who can open the
    // file; the admin-only facts only for an admin.
    use plurx_core::store::background_jobs::{EnqueueJob, EnqueueOutcome, JobPayload, JobRequest};
    // A title job is enqueued only against its demand row bound to a scanner,
    // as the dispatcher does.
    let scanner = "a".repeat(64);
    let unbound = state
        .store
        .dv_title_demands(&scanner, 0, 1_000)
        .await
        .expect("demand read")
        .into_iter()
        .find(|demand| demand.file_id == file)
        .expect("a DV title has a demand row");
    state
        .store
        .bind_dv_title_demand(unbound.probe_revision, &scanner, 1, 1_000)
        .await
        .expect("bind scanner");
    let demand = state
        .store
        .dv_title_demands(&scanner, 0, 1_000)
        .await
        .expect("demand read")
        .into_iter()
        .find(|demand| demand.file_id == file)
        .expect("bound demand");
    let job_id = uuid::Uuid::new_v4().to_string();
    let outcome = state
        .store
        .enqueue_job(EnqueueJob {
            id: job_id.clone(),
            payload: JobPayload::DvTitleScan {
                file_id: file,
                source_size: demand.source_size,
                source_mtime: demand.source_mtime,
                probe_revision: demand.probe_revision,
                scanner_digest: scanner.clone(),
            },
            dedupe_key: format!("dv-title-generation:{file}:1:test"),
            priority: 0,
            not_before_ms: 0,
            now_ms: 1,
            request: JobRequest {
                scope: "dv-title".into(),
                request_id: "a".repeat(64),
                request_digest: "a".repeat(64),
                consumer_kind: "dv_title_scan".into(),
                consumer_ref: file.to_string(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("title job");
    assert!(
        matches!(outcome, EnqueueOutcome::Accepted { .. }),
        "{outcome:?}"
    );
    let work = format!("/api/v1/enhancement-work/{job_id}");
    let (status, view) = call(&app, get(&work, Some(viewer))).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["title"], "Dolby Vision title scan");
    assert_eq!(view["file_id"], file);
    assert_eq!(view["stages"][0]["id"], "requested");
    assert_eq!(view["stages"][1]["state"], "current", "{view}");
    assert!(view["admin"].is_null(), "{view}");
    let (status, admin_view) = call(&app, get(&work, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{admin_view}");
    assert_eq!(admin_view["admin"]["cancellable"], true, "{admin_view}");
    assert_eq!(admin_view["admin"]["prioritizable"], true, "{admin_view}");

    let prioritize = format!("/api/v1/cluster/jobs/{job_id}/prioritize");
    let (status, _) = call(&app, post(&prioritize, Some(viewer), json!({}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, promoted) = call(&app, post(&prioritize, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{promoted}");
    assert_eq!(promoted, json!({"id": job_id, "prioritized": true}));
    let (status, repeated) = call(&app, post(&prioritize, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{repeated}");
    assert_eq!(promoted, repeated);
    let (status, admin_view) = call(&app, get(&work, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{admin_view}");
    assert_eq!(admin_view["admin"]["prioritizable"], false, "{admin_view}");
    assert_eq!(admin_view["admin"]["cancellable"], true, "{admin_view}");
    // Starting the title takes it off the front. Asking again while it runs
    // is already met: a 200 that says so, and the job is not put back.
    use plurx_core::store::background_jobs::{ClaimJob, ClaimOutcome, JobKind};
    let queued = state
        .store
        .background_job(&job_id)
        .await
        .expect("title job read")
        .expect("title job");
    let claimed = state
        .store
        .claim_job(ClaimJob {
            job_id: job_id.clone(),
            expected_revision: queued.revision,
            node_id: "title-node".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::DvTitleScan,
            payload_version: 1,
            now_ms: crate::state::clock_ms(),
            dispatched_at_ms: crate::state::clock_ms(),
        })
        .await
        .expect("claim title");
    assert!(
        matches!(claimed, ClaimOutcome::Claimed { .. }),
        "{claimed:?}"
    );
    assert_eq!(
        state
            .store
            .enhancement_job_priority(&job_id)
            .await
            .expect("read priority"),
        Some(false)
    );
    let (status, running) = call(&app, post(&prioritize, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{running}");
    assert_eq!(
        running,
        json!({"id": job_id, "prioritized": false, "running": true})
    );
    assert_eq!(
        state
            .store
            .enhancement_job_priority(&job_id)
            .await
            .expect("read priority"),
        Some(false)
    );
    for missing in [
        format!("/api/v1/enhancement-work/{}", uuid::Uuid::new_v4()),
        "/api/v1/enhancement-work/not-a-job".to_owned(),
    ] {
        assert_eq!(
            call(&app, get(&missing, Some(viewer))).await.0,
            StatusCode::NOT_FOUND
        );
    }
}

#[tokio::test]
async fn user_management_lifecycle_and_lockout_guards() {
    let app = test_app();
    let admin = setup_admin(&app).await;

    // Create a regular user.
    let (status, u) = call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({ "username": "kid", "password": "longenough" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let kid_id = u["id"].as_i64().expect("id");
    assert_eq!(u["is_admin"], false);

    // The new user can log in; a non-admin cannot manage users.
    let (status, login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "kid", "password": "longenough" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let kid_token = login["token"].as_str().expect("token").to_owned();
    let (status, _) = call(&app, get("/api/v1/users", Some(&kid_token))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Admin resets the kid's password → kid's session is revoked.
    let (status, _) = call(
        &app,
        put(
            &format!("/api/v1/users/{kid_id}"),
            Some(&admin),
            json!({ "password": "evenlonger1" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, get("/api/v1/me", Some(&kid_token))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "old session must die");

    // Lockout guards: the only admin can't be demoted…
    let (_, users) = call(&app, get("/api/v1/users", Some(&admin))).await;
    let admin_id = users
        .as_array()
        .expect("array")
        .iter()
        .find(|u| u["is_admin"] == true)
        .and_then(|u| u["id"].as_i64())
        .expect("admin id");
    let (status, _) = call(
        &app,
        put(
            &format!("/api/v1/users/{admin_id}"),
            Some(&admin),
            json!({ "is_admin": false }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    // …nor deleted (self-delete is refused first).
    let (status, _) = call(
        &app,
        delete(&format!("/api/v1/users/{admin_id}"), Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Promote the kid, then the original admin could be demoted; delete
    // the kid instead and confirm they're gone.
    let (status, _) = call(
        &app,
        put(
            &format!("/api/v1/users/{kid_id}"),
            Some(&admin),
            json!({ "is_admin": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &app,
        delete(&format!("/api/v1/users/{kid_id}"), Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, users) = call(&app, get("/api/v1/users", Some(&admin))).await;
    assert_eq!(users.as_array().expect("array").len(), 1);
}

/// The shared index cache is always on: Settings and Developer no longer
/// offer its switch, and the analysis summary reports the one analysis
/// control there is, Activity's pause of the analysis group (or of all
/// background work).
#[tokio::test]
async fn retired_index_cache_switch_leaves_activity_pause_as_the_analysis_control() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let (status, settings) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        settings.get("vod_index_cluster_cache").is_none(),
        "Settings no longer reports the retired switch"
    );
    let (status, readiness) = call(&app, get("/api/v1/developer/readiness", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !readiness["items"]
            .as_array()
            .expect("items")
            .iter()
            .any(|item| item["id"] == "content_analysis_repair"),
        "Developer no longer offers the retired switch"
    );
    let (status, summary) = call(&app, get("/api/v1/analysis/summary", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["paused"], json!(false));
    for (key, value, paused) in [
        ("jobs.paused.analysis", "true", true),
        ("jobs.paused.analysis", "false", false),
        ("jobs.paused.all", "true", true),
    ] {
        state
            .store
            .put_setting(key, value)
            .await
            .expect("pause switch");
        let (status, summary) = call(&app, get("/api/v1/analysis/summary", Some(&admin))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(summary["paused"], json!(paused), "{key}={value}");
    }
}

/// The Developer section's prerequisite rows, and the rule that they are
/// reporting rather than deciding.
///
/// The assertions that matter are the honest ones. Every row this test app
/// can reach is a fact about a single-node SQLite install with no roster
/// and no fleet receipt, so almost all of them must come back
/// `unobservable` with a sentence saying what was read and what was not. A
/// `met` here would be a fail-open default rendered as a green tick, which
/// is the failure mode the route exists to replace — and one of them
/// (`cache_revocation_capability`, whose accessor answers `Ok(true)` for
/// an unreplicated node because its real caller is asking a different
/// question) shipped exactly that way in the first draft.
#[tokio::test]
async fn developer_readiness_reports_what_it_reads_and_admits_what_it_cannot() {
    let (app, state) = test_app_with_state();
    let (status, _) = call(&app, get("/api/v1/developer/readiness", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let admin = setup_admin(&app).await;
    // The placement counts are this process's, and other tests in it record
    // peer refusals; one placement keeps "refusals and no placement" from
    // depending on which of them ran first.
    crate::cluster_features::record_peer(
        crate::cluster_features::Feature::RemotePlacement,
        crate::cluster_features::Reason::Placed,
        "",
        "node-b",
    );
    let (status, body) = call(&app, get("/api/v1/developer/readiness", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);

    let items = body["items"].as_array().expect("items array");
    let ids = items
        .iter()
        .map(|item| item["id"].as_str().expect("item id"))
        .collect::<Vec<_>>();
    assert_eq!(
        ids,
        vec![
            "cinema_remote_control",
            "cinema_remote_invitations",
            "macos_video_processing",
            "macos_hevc_output",
            "cinema_sharing",
            // Jellyfin compatibility: one advisory row (pinned-client
            // qualification) that never gates the switch.
            "jellyfin_compatibility",
            // The clock guard's enforcement switch. All four rows are
            // advisory; on this standalone fixture there is no remote
            // member to observe, so coverage and the consequence row are
            // `met` and the offset and NTP rows `unobservable`.
            "cluster_clock",
            // Facts only, no switch: whether a cross-node adaptive grant is
            // currently provable, and where peer encode time went.
            "adaptive_remote_placement",
            "durable_cluster_work",
            // C1: what this node's indexer may do while it serves. All four
            // rows describe an idle standalone node here.
            "indexing_while_serving",
            // D1: the processed DV upgrade's per-platform switch
            // qualification and this node's renderer and slot.
            "processed_dv_upgrade",
            "bounded_catalogue_reads",
            // E1a: the applied view. No switch; on this standalone fixture
            // the proof is met, the image is unobservable and there are no
            // readers yet.
            "applied_view",
            // Create plan: no switch; its rows read this node's planning
            // counters, so a node that has planned nothing reports `unknown`.
            "create_plan",
            "cluster_backup",
            "windows_server",
            // D-01 adds the Android TV display-mode card. Its one row is
            // advisory and reports `unobservable` on a node with no
            // display-mode telemetry; the enable switch stays available.
            "android_display_mode_match",
            "library_channels",
            "library_channel_subject_matching",
            "embedded_semantic_search",
            "dvr",
            "cluster_transport_recovery",
            "playback_control_protocol_v1",
            "prepared_quality_handoff",
            "live_hls_recovery",
            "pgs_overlay",
            "subtitle_stored_sources",
            "subtitle_cluster_sources",
            "subtitle_backfill",
            "chapter_thumbnails",
            "dolby_vision_convert",
            "dolby_vision_hdr_processing",
            "dolby_vision_display_target",
            "dolby_vision_fel_reencode",
            "dolby_vision_refit_apple",
            "dolby_vision_refit_web",
            "dolby_vision_refit_android",
            "dolby_vision_refit_linux",
            "source_probe_comparison",
            "output_preparation"
        ],
        "every Developer card with prerequisites needs a row here: {body}"
    );

    let mut seen = std::collections::BTreeMap::new();
    for item in items {
        for requirement in item["requirements"].as_array().expect("requirements") {
            let id = requirement["id"].as_str().expect("requirement id");
            let status = requirement["status"].as_str().expect("requirement status");
            assert!(
                matches!(
                    status,
                    "met" | "unmet" | "unobservable" | "unknown" | "unavailable"
                ),
                "{id} reported an unbounded status {status}"
            );
            let evidence = requirement["evidence"].as_str().expect("evidence");
            assert!(
                evidence.len() > 20,
                "{id} reported {status} with no evidence behind it: {evidence:?}"
            );
            assert!(
                seen.insert(id.to_owned(), status.to_owned()).is_none(),
                "requirement id {id} is used twice"
            );
        }
    }

    // The empty catalogue has no FEL titles awaiting a fit; the isolated
    // runtime cache has no statistics runs. Neither row claims that a title
    // was fitted or that this host has a processing helper.
    let refit_requirements = items
        .iter()
        .find(|item| item["id"] == "dolby_vision_refit_apple")
        .expect("Apple refit card")["requirements"]
        .as_array()
        .expect("refit requirements");
    for (id, evidence) in [
        (
            "refit_coverage",
            "0 of 0 Profile 7 FEL titles fitted for their current source (0 keep identity curves, 0 refused by the helper). Fits run in the background while a switch is on.".to_owned(),
        ),
        (
            "refit_spool",
            format!("0 complete and 0 partial runs, 0.0 MiB, under the runtime cache's {} directory. Delete it from this card; a later fit decodes its title again.", crate::source_probe::REFIT_SPOOL_DIR),
        ),
    ] {
        let row = refit_requirements
            .iter()
            .find(|row| row["id"] == id)
            .expect("refit inventory requirement");
        assert_eq!(row["status"], "met", "{id}: {row}");
        assert_eq!(row["evidence"], evidence, "{id}: {row}");
    }
    // The bundle is a host observation, independent of the empty catalogue.
    // Assert its bounded verdict and evidence outside the exact green set.
    let helper = refit_requirements
        .iter()
        .find(|row| row["id"] == "refit_helper")
        .expect("refit helper requirement");
    let helper_evidence = helper["evidence"].as_str().expect("helper evidence");
    match helper["status"].as_str().expect("helper status") {
        "met" => assert!(helper_evidence.starts_with(
            "The DV processing bundle on this node was built from this build's sources (refit mode "
        )),
        "unmet" => assert_eq!(
            helper_evidence,
            "No DV processing bundle on this node: it fits no titles. Other nodes may."
        ),
        "unavailable" => {
            assert!(helper_evidence.starts_with("The DV processing bundle could not be read: "))
        }
        status => panic!("unexpected refit helper status {status}: {helper}"),
    }

    // These rows describe facts this single-node fixture can prove:
    // the authoritative catalogue responds, server-side handoff exists,
    // and the DVR's tuner arithmetic leaves a recording somewhere to go —
    // that last one is a sum of two configured numbers, so it is knowable
    // on a node that has never seen a tuner.
    // `probe_reporter_named` reads a process-wide answer that any earlier
    // test in this binary may have populated, so it is met on a run that
    // probed FFprobe and unobservable on one that did not. Both are honest;
    // neither belongs in an exact set. It is asserted on its own below.
    // `stored_source_self_test` reads the process-wide self-test state,
    // which a ride-along test in this binary may have driven either way.
    // The local-cache row depends on the host filesystem and whether its
    // classifier is implemented on this platform.
    // The live FEL slot is reported only on Linux workers. This idle fixture
    // owns no reconstruction, so its single slot must be available there.
    let green = seen
        .iter()
        .filter(|(_, status)| status.as_str() == "met")
        .map(|(id, _)| id.as_str())
        .filter(|id| {
            !matches!(
                *id,
                "durable_store"
                    | "durable_tools"
                    | "durable_capacity"
                    | "durable_scratch"
                    | "probe_reporter_named"
                    | "sources_match_their_scan_whole"
                    | "stored_source_self_test"
                    | "dv_fel_live_slot"
                    | "stored_source_local_cache"
                    | "stored_source_free_space"
                    | "local_cache"
                    | "free_space"
                    | "chapter_thumbs_cache_space"
                    | "output_node_idle"
                    | "output_storage_ownership"
                    | "retention_same_filesystem"
                    // D1: the helper is the host's, and the activity row is
                    // a count rather than a requirement.
                    | "processed_upgrade_renderer"
                    | "processed_upgrade_slot"
                    | "processed_upgrade_activity"
                    | "refit_helper"
            )
        })
        .collect::<Vec<_>>();
    let live_slot = items
        .iter()
        .find(|item| item["id"] == "dolby_vision_fel_reencode")
        .expect("live FEL card")["requirements"]
        .as_array()
        .expect("live FEL requirements")
        .iter()
        .find(|row| row["id"] == "dv_fel_live_slot")
        .expect("live FEL slot requirement");
    let slot_evidence = live_slot["evidence"].as_str().expect("slot evidence");
    if cfg!(target_os = "linux") {
        assert_eq!(live_slot["status"], "met");
        assert!(
            slot_evidence.starts_with("0 of 1 live FEL reconstruction slot"),
            "the idle fixture has its live reconstruction slot: {slot_evidence}"
        );
    } else {
        assert_eq!(live_slot["status"], "unavailable");
        assert!(slot_evidence.contains("Linux playback workers only"));
    }
    // Startup inventory may settle between the two readiness requests.
    // Its status must report the same snapshot as its evidence; this
    // empty fixture owns no preparation media or pending cleanup.
    let ownership = items
        .iter()
        .find(|item| item["id"] == "output_preparation")
        .expect("output preparation card")["requirements"]
        .as_array()
        .expect("output preparation requirements")
        .iter()
        .find(|row| row["id"] == "output_storage_ownership")
        .expect("private storage ownership row");
    let evidence = ownership["evidence"].as_str().expect("storage evidence");
    let inventory_complete = evidence.contains("Startup inventory complete: true.");
    assert_eq!(
        ownership["status"],
        if inventory_complete {
            "met"
        } else {
            "unavailable"
        },
        "inventory status and evidence must describe the same snapshot"
    );
    assert_eq!(
            evidence,
            format!("Private media: 0 bytes. Pending cleanup: 0 owners, 0 bytes, oldest 0 seconds, failure none. Cold/unknown cache: 0 bytes. Startup inventory complete: {inventory_complete}. Completion keeps storage capacity until cleanup settles."),
            "the empty fixture must report its actual owned storage"
        );
    // The free-space row reads this host's disk, so it is either.
    for id in ["stored_source_self_test", "stored_source_free_space"] {
        assert!(
            seen.contains_key(id),
            "the ride-along's {id} row is reported: {seen:?}"
        );
    }
    let store_root = crate::subtitle_source::store_root(&state.runtime_cache_dir);
    let checked = if store_root.is_dir() {
        store_root
    } else {
        state.runtime_cache_dir.clone()
    };
    let expected_cache_status = if crate::subtitle_ride_along::local_filesystem(&checked).is_ok() {
        "met"
    } else {
        "unmet"
    };
    assert_eq!(
        seen.get("stored_source_local_cache").map(String::as_str),
        Some(expected_cache_status),
        "the cache row must reflect the host filesystem: {seen:?}"
    );
    assert!(
        matches!(
            seen.get("probe_reporter_named").map(String::as_str),
            Some("met" | "unobservable")
        ),
        "the reporter row never claims a build it did not read: {seen:?}"
    );
    // Live FEL occupancy is a process observation on Linux; other platforms
    // cannot read it. Its exact verdict is covered by the facts helper tests.
    let live_slot = seen.get("dv_fel_live_slot").map(String::as_str);
    #[cfg(target_os = "linux")]
    assert!(matches!(live_slot, Some("met" | "unmet")));
    #[cfg(not(target_os = "linux"))]
    assert_eq!(live_slot, Some("unavailable"));
    assert_eq!(
        green,
        vec![
            "applied_view_proof",
            "applied_view_reads",
            "authoritative_store",
            "backfill_bytes",
            "backfill_enqueued",
            "backfill_remaining",
            // The chapter-thumbnail work counter is a statement of what
            // ran (nothing yet); cache space depends on the host disk.
            // The ffmpeg row is absent here because the fixture never
            // probed a build.
            "chapter_thumbs_work",
            // The clock guard's: no committed remote member, so nothing
            // is uncovered and current evidence would refuse nothing.
            "consequence",
            "coverage",
            "create_plan_owner",
            "create_plan_peer_catalogs",
            "create_plan_refusals",
            "create_plan_replans",
            "durable_role",
            "dv_target_cache",
            // Output preparation reports its default budget, current jobs,
            // mode, and Stop state.
            "output_budget",
            "output_jobs",
            "output_mode",
            "output_stop",
            // Empty FEL catalogue and statistics spool, asserted above.
            "refit_coverage",
            "refit_spool",
            // Cross-node adaptive placement: a standalone clock admits a
            // grant, and the placement counts are read from this process.
            "remote_grant_policy",
            "remote_placements",
            "rolling_contract_built",
            "runtime",
            "server_preparation_is_real",
            "serving_cross_node",
            "serving_domain_readers",
            "serving_live_waiters",
            "serving_slots_in_use",
            "stored_source_producer",
            "tuner_reserve",
            "watch_floor"
        ]
    );
    // Order-independent because no row reachable here has a `met` branch a
    // sibling test could reach: the retained engine's two rows refuse
    // `met` by construction, and everything else is a roster or artifact
    // this process does not have.

    // A CI artifact is not reachable from a running daemon, and a roster
    // this node does not have cannot be judged. Each of these says so.
    for id in [
        "recovery_receipt",
        "fleet_receipt",
        "recovery_budgets",
        "cluster_api_advertised",
        "cache_revocation_capability",
    ] {
        assert_eq!(
            seen.get(id).map(String::as_str),
            Some("unobservable"),
            "{id} claimed to have read something this process cannot reach: {body}"
        );
    }
    // The clock guard has no member offset to bound here, and this process
    // never reads a node's time-synchronisation daemon.
    for id in ["upper_bound", "ntp"] {
        assert_eq!(
            seen.get(id).map(String::as_str),
            Some("unobservable"),
            "{id} claimed a clock fact this standalone node cannot read: {body}"
        );
    }
    // Statements about this build, true whatever the deployment looks
    // like. They flip when a candidate worker and a shipped two-player
    // client exist, not when an operator changes a setting.
    assert_eq!(
        seen.get("server_preparation_is_real").map(String::as_str),
        Some("met")
    );
    assert_eq!(
        seen.get("client_two_player_handoff").map(String::as_str),
        Some("unmet")
    );
    // The retained engine has served nothing in this process, so neither
    // of its rows has read anything. "Nothing bypassed the switch" is
    // vacuously true here and must not render as satisfied — that is the
    // same green-tick-meaning-not-checked this route exists to remove,
    // and it shipped once already in `cache_revocation_capability`.
    // The retained engine's counters are process-global and monotone, so
    // a sibling test that serves one live session changes what these rows
    // say. Assert the property that holds whatever ran first: neither row
    // may ever answer `met`, because one is a claim about coverage no
    // counter can prove and the other is about a bypass that is
    // structural. That is also what the rows are for.
    for id in ["vod_coverage_replaces_it", "no_session_bypasses_the_switch"] {
        let status = seen.get(id).map(String::as_str);
        assert!(
            matches!(status, Some("unobservable" | "unmet")),
            "{id} answered {status:?}; neither of these can be earned: {body}"
        );
    }
}

/// Advisory means advisory. This is the test that fails if anyone makes a
/// reading a precondition.
///
/// It drives the switch whose own prerequisite is `unmet` — deterministically,
/// by recording one partial-vocabulary exchange through the counter
/// production writes, because `unobservable` is the state a fresh process
/// is in and a gate spelled `if status == Unmet { refuse }` would sail
/// past a test that only ever saw `unobservable`. It then drives the
/// switch both ways: a gate that refuses only the enable would survive a
/// test that only enables.
/// The routes exist and answer before the engine does, which is the point
/// of landing them separately: a client can be built against a server that
/// schedules nothing yet.
#[tokio::test]
async fn dvr_routes_answer_from_the_store_before_any_engine_exists() {
    let app = test_app();
    let admin = setup_admin(&app).await;

    let (status, body) = call(&app, get("/api/v1/dvr/status", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["enabled"], serde_json::json!(false));
    assert_eq!(
        body["slots"]["reserve"],
        serde_json::json!(1),
        "one tuner stays reserved for viewing by default"
    );

    let (status, body) = call(&app, get("/api/v1/dvr/schedule", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["conflicts"], serde_json::json!(0));
    assert_eq!(body["rows"].as_array().expect("rows").len(), 0);

    let (status, body) = call(&app, get("/api/v1/dvr/rules", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.as_array().expect("rules").len(), 0);

    let (status, _) = call(&app, get("/api/v1/dvr/reminders?due=1", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = call(&app, get("/api/v1/dvr/recordings/nope", Some(&admin))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Recording is a switch, and the routes that would write to a disk say so
/// when it is off. A reminder does not, because a reminder is a row with a
/// time in it and needs neither a tuner nor a disk — gating it on the DVR
/// would be a gate on a feature that does not use it.
#[tokio::test]
async fn the_dvr_switch_refuses_a_recording_and_never_a_reminder() {
    let app = test_app();
    let admin = setup_admin(&app).await;

    let (status, body) = call(
        &app,
        post(
            "/api/v1/dvr/recordings",
            Some(&admin),
            serde_json::json!({"channel_id": "7.1", "airing_start": 1_789_000_800_i64}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["code"], serde_json::json!("dvr_disabled"));

    // Turning it on is one plain setting, with no readiness lookup between
    // the request and the write.
    let (status, settings) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            serde_json::json!({"dvr_enabled": true, "dvr_root": "/20t/dvr"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(settings["dvr_enabled"], serde_json::json!(true));
    assert_eq!(settings["dvr_root"], serde_json::json!("/20t/dvr"));

    // With Live TV off there is no guide, so the airing cannot be
    // resolved — and that is a different, more useful answer than
    // "recording is off".
    let (status, body) = call(
        &app,
        post(
            "/api/v1/dvr/recordings",
            Some(&admin),
            serde_json::json!({"channel_id": "7.1", "airing_start": 1_789_000_800_i64}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], serde_json::json!("airing_unknown"));

    // A reminder takes the same path and is refused for the same reason —
    // never for `dvr_disabled`, in either switch position.
    for enabled in [true, false] {
        call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                serde_json::json!({"dvr_enabled": enabled}),
            ),
        )
        .await;
        let (status, body) = call(
            &app,
            post(
                "/api/v1/dvr/reminders",
                Some(&admin),
                serde_json::json!({"channel_id": "7.1", "airing_start": 1_789_000_800_i64}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(
            body["code"],
            serde_json::json!("airing_unknown"),
            "a reminder is never refused because recording is off"
        );
    }
}

/// The DVR settings are their own transaction boundary, like the Live TV
/// tuple: mixing them would let one commit while the other's CAS reports a
/// conflict.
#[tokio::test]
async fn dvr_settings_are_not_mixed_into_a_live_tv_save() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let (status, body) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            serde_json::json!({
                "dvr_enabled": true,
                "live_tv_guide_hours": 48,
                "live_tv_config_generation": 0,
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Bounds are clamped rather than refused: a padding of an hour and a
    // half is a preference someone typed, not an attack.
    let (status, settings) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            serde_json::json!({"dvr_pad_end_s": 99_999, "dvr_tuner_reserve": 9}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(settings["dvr_pad_end_s"], serde_json::json!(3600));
    assert_eq!(settings["dvr_tuner_reserve"], serde_json::json!(4));
}

/// The webhook boundary is deliberately weaker than the guide's, because
/// it carries no credential and its whole point is a box on the operator's
/// own LAN. "Weaker" still has a shape — and the shape costs the operator
/// a literal address rather than a name, which is asserted here so nobody
/// relaxes it without meaning to.
#[test]
fn the_webhook_policy_admits_the_lan_and_refuses_the_open_internet_in_the_clear() {
    let approved = |raw: &str| crate::live_tv::approved_webhook_url(raw).is_ok();
    assert!(approved("https://hooks.example.com/plurx"));
    assert!(approved("http://10.42.4.7:8123/api/webhook/plurx"));
    assert!(approved("http://127.0.0.1:8123/hook"));
    assert!(approved("http://[fd00::1]:8123/hook"));
    assert!(
        !approved("http://example.com/hook"),
        "plain http to a public host puts the event on the internet in the clear"
    );
    assert!(
        !approved("http://ha.lan:8123/hook"),
        "a name is not resolved here — it can point somewhere else later — so a \
             hostname is only accepted over https"
    );
    assert!(
        !approved("https://user:pw@hooks.example.com/plurx"),
        "userinfo is a credential this process would then hold and log"
    );
    assert!(!approved("file:///etc/passwd"));
    assert!(!approved("ftp://example.invalid/hook"));
}

#[tokio::test]
async fn an_unmet_prerequisite_does_not_block_the_switch() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    crate::playback_control::record_partial_vocabulary_for_tests();

    let control_row = |body: &Value| -> (Value, Value) {
        let item = body["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|item| item["id"] == "playback_control_protocol_v1")
            .expect("the control protocol item")
            .clone();
        (
            item["enabled"].clone(),
            item["requirements"][0]["status"].clone(),
        )
    };

    let (_, before) = call(&app, get("/api/v1/developer/readiness", Some(&admin))).await;
    let (enabled, status) = control_row(&before);
    assert_eq!(enabled, true);
    assert_eq!(
        status, "unmet",
        "this test is worthless unless the switch's own prerequisite is refused"
    );

    for want in [true, false, true] {
        let (status, _) = call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                serde_json::json!({"playback_control_protocol_v1": want}),
            ),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "an unmet advisory prerequisite must not refuse the switch in either direction"
        );

        let (_, after) = call(&app, get("/api/v1/developer/readiness", Some(&admin))).await;
        let (enabled, requirement) = control_row(&after);
        assert_eq!(
            enabled, want,
            "the row reports the switch's real position, not the position it thinks is safe"
        );
        assert_eq!(
            requirement, "unmet",
            "turning the switch on does not make its prerequisite true"
        );
    }

    // Every switch this route reports on, not only the one whose own
    // prerequisite is refused. A gate is cheapest to add on a *different*
    // switch than the row that motivated it — refusing to turn the live
    // recovery fallback off while `vod_coverage_replaces_it` is unmet is
    // the obvious "don't strand viewers" reflex, and it is exactly the
    // shape this route exists to refuse. A test that only drives
    // `playback_control_protocol_v1` would not see it.
    let switches = call(&app, get("/api/v1/developer/readiness", Some(&admin)))
        .await
        .1["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter_map(|item| item["setting"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    assert!(
        switches.len() >= 2,
        "the readiness route reports more than one switch; if it stops, this \
             assertion is the thing that should be revisited, not deleted: {switches:?}"
    );
    for setting in switches {
        for want in [false, true, false] {
            let (status, body) = call(
                &app,
                put(
                    "/api/v1/settings",
                    Some(&admin),
                    serde_json::json!({ setting.clone(): want }),
                ),
            )
            .await;
            assert_eq!(
                status,
                StatusCode::OK,
                "no advisory prerequisite may refuse `{setting}` in either \
                     direction: {body}"
            );
            // The status code alone proves nothing here. `UpdateSettings`
            // ignores a field it does not recognise and answers 200, so a
            // name this request cannot write makes the whole loop pass by
            // writing nothing — which is exactly how the first version of
            // this test passed while carrying store keys instead of API
            // field names. Read the value back.
            assert_eq!(
                body[&setting],
                serde_json::json!(want),
                "`{setting}` did not take the value this request wrote, so this \
                     loop is not exercising the switch it names"
            );
        }
    }
}

#[tokio::test]
async fn retired_subtitle_transport_refusal_is_absent_from_settings_and_readiness() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    state
        .store
        .put_setting("playback.subtitle_not_ready_503", "1")
        .await
        .expect("retain old choice without deleting operator data");
    let (_, settings) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert!(settings.get("subtitle_not_ready_503").is_none());
    let (_, readiness) = call(&app, get("/api/v1/developer/readiness", Some(&admin))).await;
    assert!(!readiness["items"]
        .as_array()
        .expect("items")
        .iter()
        .any(|item| item["id"] == "subtitle_not_ready_503"));
}

/// Both new switches answer from the store on the next request, and the
/// settings page and the readiness route agree with the server about what
/// the stored string means.
///
/// One stored value parsed in three places is how a server ends up serving
/// overlays while the card's checkbox says off, so the spelling an
/// operator might hand-edit is the interesting input, not `1`.
#[tokio::test]
async fn a_hand_written_switch_value_reads_the_same_everywhere() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;

    // Defaults, before anyone has answered: the overlay is off and the
    // conversion is on, and both surfaces say so.
    let (_, settings) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(settings["pgs_overlay"], serde_json::json!(false));
    assert_eq!(settings["dolby_vision_convert"], serde_json::json!(true));
    assert!(!state
        .pgs_overlay_enabled()
        .await
        .expect("read the overlay switch"));
    assert!(state.transcode.dv_convert_enabled().await);

    // Both keys set on every row, because a leftover from the previous
    // one would make this pass by accident.
    for (overlay_value, convert_value, overlay, convert) in [
        ("On", "1", true, true),
        (" TRUE ", "yes", true, true),
        ("nonsense", "nonsense", false, true),
        ("0", "OFF", false, false),
        ("off", "No", false, false),
    ] {
        let stored = format!("overlay {overlay_value:?}, convert {convert_value:?}");
        state
            .store
            .put_setting(plurx_core::store::keys::PGS_OVERLAY, overlay_value)
            .await
            .expect("store a hand-written value");
        state
            .store
            .put_setting(plurx_core::store::keys::DV_CONVERT, convert_value)
            .await
            .expect("store a hand-written value");
        let (_, settings) = call(&app, get("/api/v1/settings", Some(&admin))).await;
        let (_, readiness) = call(&app, get("/api/v1/developer/readiness", Some(&admin))).await;
        let reported = |id: &str| {
            readiness["items"]
                .as_array()
                .expect("items")
                .iter()
                .find(|item| item["id"] == id)
                .expect("item")["enabled"]
                .clone()
        };
        assert_eq!(
            (
                state
                    .pgs_overlay_enabled()
                    .await
                    .expect("read the overlay switch"),
                state.transcode.dv_convert_enabled().await,
                settings["pgs_overlay"].clone(),
                settings["dolby_vision_convert"].clone(),
                reported("pgs_overlay"),
                reported("dolby_vision_convert"),
            ),
            (
                overlay,
                convert,
                serde_json::json!(overlay),
                serde_json::json!(convert),
                serde_json::json!(overlay),
                serde_json::json!(convert),
            ),
            "{stored}: the server, the settings page and the readiness route must \
                 not disagree about one stored string"
        );
    }
}

#[tokio::test]
async fn dv_processing_preferences_roundtrip_without_qualification_or_conversion_override() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let fields = [
        (
            "dolby_vision_hdr_processing",
            plurx_core::store::keys::DV_HDR_PROCESSING,
        ),
        (
            "dolby_vision_fel_reencode",
            plurx_core::store::keys::DV_FEL_REENCODE,
        ),
    ];
    let (_, initial) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    for (field, key) in fields {
        assert_eq!(initial[field], false);
        assert_eq!(
            state
                .store
                .get_setting(key)
                .await
                .expect("read persisted preference"),
            None
        );
    }
    assert_eq!(initial["dolby_vision_convert"], true);
    #[cfg(target_os = "linux")]
    let fel_helper_installed = crate::vodencode::dv_runtime::ToolSet::capture()
        .await
        .ok()
        .flatten()
        .is_some();
    #[cfg(not(target_os = "linux"))]
    let fel_helper_installed = false;
    // Each new preference can be on or off with either conversion permission.
    // Missing backend evidence never changes the saved choices or permission.
    for convert in [false, true] {
        for hdr in [false, true] {
            for fel in [false, true] {
                let (status, saved) = call(
                    &app,
                    put(
                        "/api/v1/settings",
                        Some(&admin),
                        json!({
                            "dolby_vision_convert": convert,
                            "dolby_vision_hdr_processing": hdr,
                            "dolby_vision_fel_reencode": fel,
                        }),
                    ),
                )
                .await;
                assert_eq!(status, StatusCode::OK, "{saved}");
                let (_, read) = call(&app, get("/api/v1/settings", Some(&admin))).await;
                let (_, readiness) =
                    call(&app, get("/api/v1/developer/readiness", Some(&admin))).await;
                for ((field, key), want) in fields.into_iter().zip([hdr, fel]) {
                    assert_eq!(saved[field], want);
                    assert_eq!(read[field], want);
                    assert_eq!(
                        state
                            .store
                            .get_setting(key)
                            .await
                            .expect("read persisted preference")
                            .as_deref(),
                        Some(if want { "1" } else { "0" })
                    );
                    let item = readiness["items"]
                        .as_array()
                        .expect("readiness items")
                        .iter()
                        .find(|item| item["id"] == field)
                        .expect("preference readiness item");
                    assert_eq!(item["enabled"], want);
                    assert_eq!(item["setting"], field);
                    let requirements = item["requirements"]
                        .as_array()
                        .expect("readiness requirements");
                    if field == "dolby_vision_fel_reencode" {
                        // Computed from this node: the helper and the conversion
                        // permission decide the backend row, never the saved choice.
                        assert_eq!(requirements.len(), 6);
                        assert_eq!(
                            requirements[0]["status"],
                            if convert && fel_helper_installed {
                                "met"
                            } else {
                                "unmet"
                            },
                            "{requirements:?}"
                        );
                        assert_eq!(requirements[1]["id"], "dv_fel_worker_budget");
                        assert_eq!(requirements[2]["id"], "dv_fel_live_slot");
                    } else {
                        assert_eq!(requirements.len(), 4);
                        assert_eq!(requirements[0]["status"], "unmet");
                        assert!(requirements.iter().all(|row| row["status"] != "met"));
                    }
                }
                assert_eq!(read["dolby_vision_convert"], convert);
                assert_eq!(state.transcode.dv_convert_enabled().await, convert);
            }
        }
    }
    // Partial settings writes preserve the independent choices, and use the
    // same handwritten switch parsing as the administrative readiness view.
    for (raw, want) in [(" TRUE ", true), ("off", false), ("nonsense", false)] {
        for (field, key) in fields {
            state
                .store
                .put_setting(key, raw)
                .await
                .expect("write handwritten preference");
            let (_, read) = call(&app, get("/api/v1/settings", Some(&admin))).await;
            let (_, readiness) = call(&app, get("/api/v1/developer/readiness", Some(&admin))).await;
            assert_eq!(read[field], want);
            let item = readiness["items"]
                .as_array()
                .expect("readiness items")
                .iter()
                .find(|item| item["id"] == field)
                .expect("preference readiness item");
            assert_eq!(item["enabled"], want);
        }
    }
    call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "dolby_vision_hdr_processing": true, "dolby_vision_fel_reencode": false,
            }),
        ),
    )
    .await;
    let (status, partial) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({"dolby_vision_fel_reencode": true}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(partial["dolby_vision_hdr_processing"], true);
    assert_eq!(partial["dolby_vision_fel_reencode"], true);
    assert_eq!(partial["dolby_vision_convert"], true);
}

#[tokio::test]
async fn dv_processing_preferences_are_admin_settings_and_never_mix_with_live_tv_cas() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    for (field, key) in [
        (
            "dolby_vision_hdr_processing",
            plurx_core::store::keys::DV_HDR_PROCESSING,
        ),
        (
            "dolby_vision_fel_reencode",
            plurx_core::store::keys::DV_FEL_REENCODE,
        ),
    ] {
        assert_eq!(
            call(&app, put("/api/v1/settings", None, json!({field: true})))
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        let (status, body) = call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                json!({
                    field: true, "live_tv_enabled": false, "live_tv_config_generation": 0,
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            state
                .store
                .get_setting(key)
                .await
                .expect("read persisted preference"),
            None
        );
        let (status, _) = call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                json!({
                    field: true, "auth_token_idle_days": 0,
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            state
                .store
                .get_setting(key)
                .await
                .expect("read persisted preference"),
            None
        );
    }
}

/// The switches take effect on the next request rather than at the next
/// restart, which is the whole reason they stopped being environment
/// variables.
#[tokio::test]
async fn turning_a_switch_on_needs_no_restart() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    assert!(!state
        .pgs_overlay_enabled()
        .await
        .expect("read the overlay switch"));

    let (status, body) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            serde_json::json!({"pgs_overlay": true, "dolby_vision_convert": false}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        state
            .pgs_overlay_enabled()
            .await
            .expect("read the overlay switch"),
        "the same process has to honour the switch it was just given"
    );
    assert!(
        !state.transcode.dv_convert_enabled().await,
        "the transcoder reads the switch, not the value this process booted with"
    );
}

#[tokio::test]
async fn transcoder_optimization_is_admin_only_node_scoped_and_admitted() {
    let (app, state) = test_app_with_state();
    let request = json!({"node_id": state.node_id});
    assert_eq!(
        call(&app, post("/api/v1/system/transcoder", None, request))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let admin = setup_admin(&app).await;
    assert_eq!(
        call(
            &app,
            post(
                "/api/v1/system/transcoder",
                Some(&admin),
                json!({"node_id":"different-node"})
            )
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let permit = state
        .transcode
        .admit_transcoder_benchmark()
        .await
        .expect("idle admission");
    assert!(state.transcode.admit_transcoder_benchmark().await.is_none());
    assert!(!state.transcode.pretranscode_worker_idle());
    drop(permit);
    assert!(state.transcode.pretranscode_worker_idle());
}

#[tokio::test]
async fn hardware_preference_is_admin_only_node_scoped_and_pending_restart() {
    let (app, state) = test_app_with_state();
    let request = json!({"node_id": state.node_id, "preference": "qsv"});
    assert_eq!(
        call(
            &app,
            put("/api/v1/system/transcoder", None, request.clone())
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let admin = setup_admin(&app).await;
    state
        .store
        .put_setting(plurx_core::store::keys::HWACCEL, "nvenc")
        .await
        .expect("global preference");
    for (node, preference, expected) in [
        ("different-node", "qsv", StatusCode::CONFLICT),
        (state.node_id.as_str(), "unknown", StatusCode::BAD_REQUEST),
    ] {
        assert_eq!(
            call(
                &app,
                put(
                    "/api/v1/system/transcoder",
                    Some(&admin),
                    json!({"node_id": node, "preference": preference})
                )
            )
            .await
            .0,
            expected
        );
    }
    let (status, result) = call(
        &app,
        put("/api/v1/system/transcoder", Some(&admin), request),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["restart_required"], true);
    assert_eq!(
        state
            .store
            .get_setting(&crate::state::node_hwaccel_key(&state.node_id))
            .await
            .expect("saved node preference")
            .as_deref(),
        Some("qsv")
    );
    assert_eq!(
        state
            .store
            .get_setting(plurx_core::store::keys::HWACCEL)
            .await
            .expect("saved node preference")
            .as_deref(),
        Some("nvenc")
    );
    assert_eq!(
        state
            .store
            .get_setting(&crate::state::node_hwaccel_key("different-node"))
            .await
            .expect("saved node preference"),
        None
    );
    let (status, system) = call(&app, get("/api/v1/system", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(system["hwaccel_requested"], "qsv");
    assert_eq!(system["hwaccel_pref"], state.system.hwaccel_pref);
}

#[tokio::test]
async fn system_info_is_admin_only() {
    let app = test_app();
    let (status, _) = call(&app, get("/api/v1/system", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let admin = setup_admin(&app).await;
    let (status, body) = call(&app, get("/api/v1/system", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["version"].is_string());
    assert!(body["encoders"].is_object());
    assert!(
        body["encoders"]["quality_rc"].is_object(),
        "the fleet census must expose each family's behavioral quality-mode verdict: {body}"
    );
    assert_eq!(
        body["encoders"]["quality_rc"]["default_rate_mode"],
        serde_json::json!({
            "software": "bitrate",
            "nvenc": "bitrate",
            "qsv": "bitrate",
            "vaapi": "bitrate",
            "videotoolbox": "bitrate",
        }),
        "each reported family default must remain independently inspectable: {body}"
    );
    assert_eq!(body["replication"]["backend"], "sqlite");
    assert_eq!(body["replication"]["health"], "single_node");
    assert_eq!(body["replication"]["clustered"], false);
    assert!(
        body["replication"]["explanation"]
            .as_str()
            .is_some_and(|text| text.contains("stored only on this server")),
        "SQLite must not be presented as synced: {body}"
    );
    let replication = body["replication"].as_object().expect("status object");
    assert_eq!(
        replication
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        [
            "backend",
            "checked_at",
            "clustered",
            "explanation",
            "health",
            "last_applied_index",
            "last_applied_term",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        "the status payload must not grow user, media, path, token, or membership data"
    );
    assert_eq!(body["users"], 1);
}

/// The ingress list is the cluster's topology. It is not admin-only —
/// every household member's player needs it to retry a stream through
/// another node — but it is not public either, and it must never appear
/// on the credential-free identity endpoint the clients use to probe an
/// unknown candidate.
#[tokio::test]
async fn the_ingress_list_is_for_signed_in_viewers_and_nobody_else() {
    let app = test_app();
    let (status, _) = call(&app, get("/api/v1/cluster/ingress", None)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "an anonymous prober may not enumerate the cluster"
    );

    let admin = setup_admin(&app).await;
    call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({ "username": "viewer", "password": "longenough" }),
        ),
    )
    .await;
    let (_, login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "viewer", "password": "longenough" }),
        ),
    )
    .await;
    let viewer = login["token"].as_str().expect("token").to_owned();

    let (status, body) = call(&app, get("/api/v1/cluster/ingress", Some(&viewer))).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "an ordinary viewer's player needs this list: {body}"
    );
    assert!(body["node_urls"].is_array(), "{body}");

    let (status, _) = call(&app, get("/api/v1/cluster/ingress", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);

    // And it is not smuggled back onto the public identity endpoint,
    // which both clients deliberately call without a credential.
    let (_, info) = call(&app, get("/api/v1/server", None)).await;
    assert!(
        info.get("node_urls").is_none(),
        "the identity probe must not carry the cluster's addresses: {info}"
    );
}

#[tokio::test]
async fn cluster_membership_controls_are_admin_only_and_sqlite_is_explicit() {
    let app = test_app();
    let (status, _) = call(&app, get("/api/v1/cluster/nodes", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(&app, get("/api/v1/cluster/media", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let admin = setup_admin(&app).await;
    let (status, media) = call(&app, get("/api/v1/cluster/media", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        media["protocol_version"],
        crate::media_pool::PROTOCOL_VERSION
    );
    assert_eq!(media["remote_placement_enabled"], false);
    assert_eq!(media["remote_placement_rollout_ready"], false);
    assert_eq!(media["remote_placement_ready"], false);
    assert_eq!(media["session_takeover_enabled"], false);
    assert_eq!(media["session_takeover_ready"], false);
    assert_eq!(media["local_active_sessions"], 0);
    assert_eq!(media["nodes"].as_array().map(Vec::len), Some(1));
    assert!(
        !media.to_string().contains("path"),
        "media directory diagnostics must not expose source paths: {media}"
    );
    let (status, body) = call(&app, get("/api/v1/cluster/nodes", Some(&admin))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "membership_unavailable");

    // Narrowing the cluster's protocol range locks out every binary that
    // does not implement the new one, so both directions are admin-only and
    // both fail closed where there is no replicated membership to change.
    for route in [
        "/api/v1/cluster/protocol/learner/activate",
        "/api/v1/cluster/protocol/learner/deactivate",
    ] {
        let (status, _) = call(&app, post(route, None, json!({}))).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{route} must be admin-only"
        );
        let (status, body) = call(&app, post(route, Some(&admin), json!({}))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{route}: {body}");
        assert_eq!(body["code"], "membership_unavailable", "{route}");
    }

    for route in [
        "/api/v1/cluster/election",
        "/api/v1/cluster/nodes/node-b/maintenance",
    ] {
        let (status, _) = call(&app, post(route, None, json!({}))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{route}");
        let (status, body) = call(&app, post(route, Some(&admin), json!({}))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{route}: {body}");
        assert_eq!(body["code"], "membership_unavailable", "{route}");
    }
    let maintenance = "/api/v1/cluster/nodes/node-b/maintenance";
    let (status, _) = call(&app, delete(maintenance, None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = call(&app, delete(maintenance, Some(&admin))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "membership_unavailable");

    let (status, _) = call(
        &app,
        put(
            "/api/v1/settings",
            None,
            json!({ "cluster_media_pool_enabled": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "cluster_media_pool_enabled": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["cluster_media_pool_enabled"], true);
    assert_eq!(
        body["cluster_media_pool_ready"], false,
        "standalone observation stays advisory"
    );
    let (status, body) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "cluster_media_pool_enabled": false }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["cluster_media_pool_enabled"], false);
    assert_eq!(body["cluster_media_pool_ready"], false);
    assert_eq!(body["cluster_session_takeover_enabled"], false);

    let (status, _) = call(
        &app,
        put(
            "/api/v1/settings",
            None,
            json!({ "cluster_session_takeover_enabled": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "cluster_session_takeover_enabled": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["cluster_session_takeover_enabled"], true);
    let (status, body) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "cluster_session_takeover_enabled": false }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["cluster_session_takeover_enabled"], false);

    let leave_body = json!({ "node_id": "test-node" });
    let (status, _) = call(
        &app,
        post("/api/v1/cluster/leave", None, leave_body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = call(
        &app,
        post(
            "/api/v1/cluster/leave",
            Some(&admin),
            json!({ "node_id": "another-node" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "leave_node_mismatch");
    let (status, body) = call(
        &app,
        post("/api/v1/cluster/leave", Some(&admin), leave_body),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "membership_unavailable");

    let (status, _) = call(
        &app,
        post("/api/v1/cluster/nodes/node-b/promote", None, json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = call(
        &app,
        post(
            "/api/v1/cluster/nodes/node-b/promote",
            Some(&admin),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "membership_unavailable");

    let (status, body) = call(
        &app,
        post(
            "/api/v1/cluster/join-tokens",
            Some(&admin),
            json!({ "expires_in_seconds": 600 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "membership_unavailable");

    let (status, body) = call(
        &app,
        post(
            "/api/v1/cluster/join/redeem",
            None,
            json!({
                "token_digest": "00".repeat(32),
                "raft_id": 2,
                "node_id": "joining-node",
                "raft_address": "127.0.0.1:32411",
                "api_address": "127.0.0.1:32412",
                "schema_version": 6,
                "protocol_version": 4
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "membership_unavailable");

    let (status, _) = call(
        &app,
        post(
            "/api/v1/cluster/join/redeem",
            None,
            json!({
                "token": "a complete join token must never cross this route",
                "node_id": "joining-node"
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Learner issuance has a wire-distinct endpoint. The joining node's
    // request still carries no role: redemption derives it from the
    // coordinator's own issued-token record.
    let (status, _) = call(
        &app,
        post(
            "/api/v1/cluster/learner-join-tokens",
            None,
            json!({ "expires_in_seconds": 600 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = call(
        &app,
        post(
            "/api/v1/cluster/learner-join-tokens",
            Some(&admin),
            json!({ "expires_in_seconds": 600 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "membership_unavailable");

    let (status, _) = call(
        &app,
        post(
            "/api/v1/cluster/join-tokens",
            Some(&admin),
            json!({ "expires_in_seconds": 600, "role": "observer" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

/// The storage numbers have to reach `/system`, and an unmeasured server
/// has to say so rather than reporting zeroes. A probe that runs perfectly
/// and never surfaces is the same to an operator as one that never ran.
#[tokio::test]
async fn storage_is_reported_and_remeasurable() {
    let app = test_app();
    let admin = setup_admin(&app).await;

    // Before any probe: present, and honestly empty.
    let (status, body) = call(&app, get("/api/v1/system", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["storage"]["ran"], false);
    assert!(body["storage"]["measured_at"].is_null());

    // Re-measuring with no libraries is a no-op rather than an error: there
    // is nothing to read, which is not a failure to read.
    let (status, _) = call(
        &app,
        post("/api/v1/system/storage", Some(&admin), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // With a library, the probe runs and the mount appears with a number.
    // A sparse file big enough to sample keeps the probe from writing its own
    // 512 MB temporary file into the test's directory.
    let dir = crate::test_tempdir().expect("tempdir");
    std::fs::File::create(dir.path().join("big.mkv"))
        .expect("create")
        .set_len(512 * 1024 * 1024)
        .expect("size");
    let (status, _) = call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({"name": "M", "kind": "movies", "paths": [dir.path()]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, st) = call(
        &app,
        post("/api/v1/system/storage", Some(&admin), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(st["ran"], true);
    assert_eq!(st["mounts"].as_array().expect("mounts").len(), 1);
    assert!(st["mounts"][0]["read_bps"].is_number(), "{st}");
    assert_eq!(st["mounts"][0]["temporary_file"], false);

    // And it is the same report GET /system serves, not a second one.
    let (_, body) = call(&app, get("/api/v1/system", Some(&admin))).await;
    assert_eq!(body["storage"]["measured_at"], st["measured_at"]);
}

#[tokio::test]
async fn storage_remeasure_is_admin_only() {
    let app = test_app();
    let (status, _) = call(&app, post("/api/v1/system/storage", None, json!({}))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// The tone-map census routes are admin-only, and an idle node reports an
/// idle census with its storage key and no result — in its own route and
/// inside `/system` as `tone_map.census`. Nothing here starts a run: that
/// spawns real ffmpeg and is covered in `pipeprobe::census`.
#[tokio::test]
async fn tone_map_census_routes_are_admin_only_and_report_idle() {
    let app = test_app();
    for request in [
        get("/api/v1/system/tone-map/census", None),
        post("/api/v1/system/tone-map/census", None, json!({})),
        post("/api/v1/system/tone-map/census/stop", None, json!({})),
        get(
            "/api/v1/system/tone-map/census/stills/cpu-maxcll-1000.png",
            None,
        ),
    ] {
        let (status, _) = call(&app, request).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let admin = setup_admin(&app).await;
    let (status, census) = call(&app, get("/api/v1/system/tone-map/census", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(census["state"], "idle");
    assert!(census["result"].is_null());
    assert!(census["key"]["encoder_family"].is_string());
    let (_, sys) = call(&app, get("/api/v1/system", Some(&admin))).await;
    assert_eq!(sys["tone_map"]["census"], census);
    let (status, stopped) = call(
        &app,
        post(
            "/api/v1/system/tone-map/census/stop",
            Some(&admin),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stopped["state"], "idle", "stopping nothing changes nothing");
    let (status, _) = call(
        &app,
        get(
            "/api/v1/system/tone-map/census/stills/..%2Fcensus.json",
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn activity_names_when_this_node_next_looks_for_new_files() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let discovery = |detail: &Value| detail["analysis"]["discovery"].clone();

    let before = crate::state::clock_ms() / 1000 * 1000;
    let (_, detail) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    let after = crate::state::clock_ms();
    let fresh = discovery(&detail);
    assert_eq!(
        fresh["every_mins"], 15,
        "an absent cadence is the 15 min default: {fresh}"
    );
    assert!(
        fresh["last_ms"].is_null(),
        "this node has not looked yet: {fresh}"
    );
    let next = fresh["next_ms"]
        .as_i64()
        .expect("a pass that never ran is due now");
    assert!(
        (before..=after).contains(&next),
        "due now, not later: {next} in {before}..={after}"
    );

    // A stored 0 is no longer a stop: the cadence reads as its floor.
    state
        .store
        .put_setting(plurx_core::store::keys::VOD_INDEX_MINS, "0")
        .await
        .expect("store a retired zero cadence");
    let (_, detail) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    let floored = discovery(&detail);
    assert_eq!(floored["every_mins"], 15, "{floored}");
    assert!(floored["next_ms"].is_i64(), "{floored}");

    // Activity's pause is the stop, and a paused group names no next look.
    state
        .store
        .put_setting(
            &plurx_core::store::background_jobs::job_pause_key(Some("analysis")),
            "true",
        )
        .await
        .expect("pause analysis");
    let (_, detail) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    let paused = discovery(&detail);
    assert_eq!(paused["every_mins"], 15);
    assert!(
        paused["next_ms"].is_null(),
        "a paused group names no next time: {paused}"
    );
}

#[tokio::test]
async fn activity_requires_auth_and_reports_idle() {
    let app = test_app();
    let (status, _) = call(&app, get("/api/v1/activity", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let admin = setup_admin(&app).await;
    let (status, raw) = call_text(&app, get("/api/v1/activity", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(raw, "[]", "SQLite keeps the exact legacy summary payload");
    let body: Value = serde_json::from_str(&raw).expect("activity JSON");
    assert!(body.as_array().expect("array").is_empty(), "idle = empty");

    let (status, raw) = call_text(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    let detail: Value = serde_json::from_str(&raw).expect("activity detail JSON");
    assert_eq!(
        detail
            .as_object()
            .expect("activity detail object")
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        [
            "analysis",
            "clustered",
            "deliveries",
            // Recording and Live TV both run on one unreplicated node, so
            // their keys are in the base payload rather than behind the
            // clustered branch.
            "dvr",
            // Topology for an admin only; a household reader gets none.
            "leader_node_id",
            "live_tv",
            "local_node_id",
            "nodes",
            "offline",
            // This node's own child processes, for an admin only (plan
            // P-02 §3.2); node-local, so not a clustered-only field.
            "processes",
            "producing",
            "receiver_processed",
            "retained_output",
            "retained_output_node",
            "scans",
            "sessions",
            "source_processed",
            "trakt",
            // Local worker observations are useful on SQLite too, with the
            // nodes that were observed (learner workers included).
            "worker_observed_nodes",
            "workers",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        "SQLite includes local analysis and worker health"
    );
    assert_eq!(
        detail["clustered"], false,
        "SQLite reports its standalone role"
    );
    assert_eq!(detail["analysis"]["paused"], false);
    assert_eq!(detail["analysis"]["total"], 0);
    assert!(
        detail["sessions"].as_array().is_some_and(Vec::is_empty),
        "native sessions retains its existing array shape"
    );

    call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({ "username": "viewer", "password": "longenough" }),
        ),
    )
    .await;
    let (_, login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "viewer", "password": "longenough" }),
        ),
    )
    .await;
    let viewer = login["token"].as_str().expect("viewer token");
    let (_, viewer_detail) = call(&app, get("/api/v1/activity/detail", Some(viewer))).await;
    assert!(
        viewer_detail.get("analysis").is_none(),
        "operator queue health stays out of ordinary household responses"
    );
    assert!(
        viewer_detail.get("workers").is_none(),
        "worker capacity and process observations remain admin-only"
    );
    for key in ["nodes", "local_node_id", "leader_node_id"] {
        assert!(
            viewer_detail.get(key).is_none(),
            "{key}: cluster topology is an operator view"
        );
    }
    let (_, admin_detail) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    assert!(admin_detail["nodes"].is_object() && admin_detail["local_node_id"].is_string());
}

// The gap this closes: a producer pass holds an encoder for up to six
// hours, and until it reported itself the only way to find out what a busy
// ffmpeg was doing — or why it had chosen that file — was `ps` on the box.
#[tokio::test]
async fn a_pre_transcode_pass_says_what_it_is_doing_and_why() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;

    let (_, body) = call(&app, get("/api/v1/activity", Some(&admin))).await;
    assert!(
        body.as_array().expect("array").is_empty(),
        "no pass running = nothing claimed"
    );

    state
        .jobs
        .set_producing(Some(crate::state::ProducingNow {
            title: "Willow".into(),
            reason: crate::produce::REASON_IN_PROGRESS.to_owned(),
            index: 2,
            total: 12,
        }))
        .await;

    let (status, body) = call(&app, get("/api/v1/activity", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    let acts = body.as_array().expect("array");
    let a = acts
        .iter()
        .find(|a| a["kind"] == "produce")
        .expect("the pass is in the activity feed");
    assert!(
        a["label"].as_str().unwrap_or_default().contains("Willow"),
        "the title is named: {a}"
    );
    let detail = a["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains("in progress") && detail.contains("2 of 12"),
        "why it was chosen, and how far in: {detail}"
    );

    // And on the page that has a stop button next to it.
    let (_, page) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    assert_eq!(page["producing"]["title"], "Willow");
}

/// Plan P-02 §3.2: every child is attributable from inside the product.
/// The Activity page lists it with its priority class, purpose and the
/// nice/I/O/OOM values the kernel reports; only an admin sees the list
/// and only an admin can stop a child from it; `/metrics` counts it.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_activity_page_lists_each_child_with_its_class_and_an_admin_can_stop_it() {
    use std::os::unix::process::ExitStatusExt;

    let (app, _state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({ "username": "viewer", "password": "longenough" }),
        ),
    )
    .await;
    let (_, login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "viewer", "password": "longenough" }),
        ),
    )
    .await;
    let viewer = login["token"].as_str().expect("token").to_owned();

    let mut command = tokio::process::Command::new("sleep");
    command.arg("300").kill_on_drop(true);
    let (mut child, _job) = crate::process_control::spawn_job_owned(
        &mut command,
        crate::process_control::ChildWork::background("activity page test"),
    )
    .expect("spawn");
    let pid = child.id().expect("running child");

    let (status, page) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    let row = page["processes"]
        .as_array()
        .expect("admins get the process list")
        .iter()
        .find(|row| row["pid"] == pid)
        .unwrap_or_else(|| panic!("child {pid} is listed: {page}"))
        .clone();
    assert_eq!(row["class"], "background");
    assert_eq!(row["purpose"], "activity page test");
    assert_eq!(row["program"], "sleep");
    assert_eq!(
        row["reason"],
        "nobody is waiting on it, so it yields to playback"
    );
    assert_eq!(row["requested"]["nice"], 15);
    assert_eq!(row["requested"]["io_level"], 7);
    assert_eq!(row["requested"]["oom_score_adj"], 800);
    assert!(row["observed"]["nice"].as_i64().expect("nice read back") >= 15);
    assert_eq!(row["observed"]["io_class"], "best_effort");
    assert_eq!(row["applied"], true);
    assert_eq!(row["stoppable"], true);

    let (_, metrics) = call_text(&app, get("/metrics", None)).await;
    assert!(
        metrics.contains("plurx_child_processes{class=\"background\"} ")
            && metrics.contains("plurx_child_spawns_total{class=\"realtime\"} ")
            && metrics.contains("plurx_child_priority_unapplied_total{class=\"background\"} "),
        "{metrics}"
    );

    let (_, viewer_page) = call(&app, get("/api/v1/activity/detail", Some(&viewer))).await;
    assert!(
        viewer_page.get("processes").is_none(),
        "machine processes are an operator view"
    );
    let stop = format!("/api/v1/activity/processes/{pid}");
    let (status, _) = call(&app, delete(&stop, Some(&viewer))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(&app, delete(&stop, None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, body) = call(&app, delete(&stop, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let exited = tokio::time::timeout(std::time::Duration::from_secs(10), child.wait())
        .await
        .expect("the stopped child exits")
        .expect("wait");
    assert_eq!(exited.signal(), Some(libc::SIGKILL));

    drop(_job);
    let (status, _) = call(&app, delete(&stop, Some(&admin))).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a pid the launcher no longer lists cannot be signalled"
    );
}

#[tokio::test]
async fn stopping_the_producer_is_admin_only_and_needs_one_to_be_running() {
    let (app, state) = test_app_with_state();
    let (status, _) = call(&app, delete("/api/v1/activity/producer", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let admin = setup_admin(&app).await;
    call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({ "username": "viewer", "password": "longenough" }),
        ),
    )
    .await;
    let (_, login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "viewer", "password": "longenough" }),
        ),
    )
    .await;
    let viewer = login["token"].as_str().expect("token").to_owned();
    let (status, _) = call(&app, delete("/api/v1/activity/producer", Some(&viewer))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "not a viewer's button");

    // Nothing running: say so rather than pretending to have stopped it.
    let (status, _) = call(&app, delete("/api/v1/activity/producer", Some(&admin))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    assert!(
        !state.jobs.stop_producing(),
        "idle producer cannot be stopped"
    );
}

#[tokio::test]
async fn logs_endpoint_is_admin_only() {
    let (app, state) = test_app_with_state();
    let (status, _) = call(&app, get("/api/v1/system/logs", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let admin = setup_admin(&app).await;
    let (status, body) = call(
        &app,
        get("/api/v1/system/logs?level=info&limit=50", Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.is_array());

    state.cluster_logs.push(crate::logbuf::LogEntry {
        ts_ms: 1,
        level: "INFO".to_owned(),
        target: "plurx_core::cluster::membership".to_owned(),
        message: "cluster-only proof".to_owned(),
    });
    let (status, body) = call(
        &app,
        get(
            "/api/v1/system/logs?scope=cluster&level=info&limit=50",
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body[0]["message"], "cluster-only proof");
}

/// Review 3 S9: the viewer's first-frame beacon is what starts the processed
/// upgrade, and only for the session it names. A `ttff` naming one session
/// takes that session's waiting upgrade and leaves another session's waiting;
/// a beacon of another kind takes nothing.
#[tokio::test]
async fn a_ttff_client_log_schedules_only_the_named_sessions_upgrade() {
    use super::hls::processed_upgrade::{
        is_waiting, register, tests::ordinary_request, UpgradeIntent,
    };
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let user_id = state
        .store
        .get_user_by_username("paul")
        .await
        .expect("user read")
        .expect("the admin")
        .id;
    let waiting = || {
        let playback = uuid::Uuid::new_v4().to_string();
        let session = uuid::Uuid::new_v4().to_string();
        register(UpgradeIntent {
            user_id,
            playback_id: playback.clone(),
            session_id: session.clone(),
            incarnation_id: uuid::Uuid::new_v4().to_string(),
            request: ordinary_request(&playback),
            hdr10_intent: false,
            auto_policy: false,
            network: None,
            network_prior: None,
            incumbent_receipt: None,
        });
        session
    };
    let named = waiting();
    let other = waiting();
    let beacon = |event: &str, session: &str| {
        post(
            "/api/v1/client-log",
            Some(&admin),
            json!({ "level": "info", "event": event, "session_id": session, "file_id": 7, "ms": 850 }),
        )
    };
    let (status, _) = call(&app, beacon("playback_failed", &named)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        is_waiting(&named),
        "a beacon that is not a first frame takes nothing"
    );
    let (status, _) = call(&app, beacon("ttff", &named)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        !is_waiting(&named),
        "the named session's first frame took its upgrade"
    );
    assert!(
        is_waiting(&other),
        "another session's upgrade still waits for its own frame"
    );
}

#[tokio::test]
async fn client_log_requires_auth_and_accepts_reports() {
    let app = test_app();
    // Unauthenticated → 401 (rejected before the body is read).
    let (status, _) = call(
        &app,
        post("/api/v1/client-log", None, json!({ "event": "x" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // A signed-in user's playback error is accepted (204, empty body).
    let admin = setup_admin(&app).await;
    let (status, _) = call(
        &app,
        post(
            "/api/v1/client-log",
            Some(&admin),
            json!({
                "level": "error",
                "event": "playback_failed",
                "message": "format not supported by this browser",
                "method": "remux",
                "code": 4,
                "ua": "Safari"
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Persistence is asynchronous by contract: poll the admin reader, not
    // the handler response, and prove the accepted report became a row.
    let mut rows = serde_json::Value::Null;
    for _ in 0..50 {
        let (read_status, body) = call(
            &app,
            get(
                "/api/v1/system/playback-events?event=playback_failed&limit=5000",
                Some(&admin),
            ),
        )
        .await;
        assert_eq!(read_status, StatusCode::OK);
        if body.as_array().is_some_and(|rows| !rows.is_empty()) {
            rows = body;
            break;
        }
        tokio::task::yield_now().await;
    }
    let row = rows
        .as_array()
        .and_then(|rows| rows.first())
        .expect("client log was persisted asynchronously");
    assert_eq!(row["event"], "playback_failed");
    assert_eq!(row["method"], "remux");
    assert!(row["user_id"].as_i64().is_some());
    assert!(row["speed_recent"].is_null(), "no live session was joined");

    let (status, _) = call(&app, get("/api/v1/system/playback-events", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "telemetry_retain_days": 0 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &app,
        post(
            "/api/v1/client-log",
            Some(&admin),
            json!({ "event": "disabled_telemetry_proof", "message": "still logs" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    let (_, body) = call(
        &app,
        get(
            "/api/v1/system/playback-events?event=disabled_telemetry_proof",
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(body.as_array().map(Vec::len), Some(0));

    // A near-empty body is tolerated too (all fields optional).
    let (status, _) = call(&app, post("/api/v1/client-log", Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn client_log_accepts_error_reports_with_bounded_stack() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let (status, _) = call(
        &app,
        post(
            "/api/v1/client-log",
            Some(&admin),
            json!({
                "level": "error",
                "event": "client_error",
                "detail": "error",
                "message": "load failed",
                "src": "/assets/core/cards.js",
                "line": 17,
                "col": 9,
                "stack": "x".repeat(3_000)
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

/// C-08 M5 row 1 end to end: a `ttff` beacon is counted under the class
/// of the requester's own `User-Agent` header — not the client's `ua`
/// field, which is free text — and over IPv6 or no peer at all, where the
/// network identity is `None`.
#[tokio::test]
async fn a_ttff_beacon_is_labelled_by_the_requesters_client_class() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let bucket = r#"plurx_ttff_ms_bucket{method="remux",client="firefox",le="120000"} "#;
    let read = || {
        crate::telemetry::prometheus()
            .lines()
            .find_map(|line| line.strip_prefix(bucket).map(str::to_owned))
            .and_then(|value| value.parse::<u64>().ok())
            .expect("the firefox bucket renders")
    };
    let before = read();
    let mut request = post(
        "/api/v1/client-log",
        Some(&admin),
        json!({ "event": "ttff", "method": "remux", "ms": 97_000, "ua": "Safari" }),
    );
    request.headers_mut().insert(
        axum::http::header::USER_AGENT,
        axum::http::HeaderValue::from_static(super::test_agents::FIREFOX_WINDOWS_UA),
    );
    let (status, _) = call(&app, request).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // Recorded on the handler's spawned task.
    for _ in 0..200 {
        if read() > before {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(read() > before, "the ttff never reached client=\"firefox\"");
}

/// C-08 M5 row 4 end to end: a real direct-play GET opens the start
/// attempt, and the viewer's `ttff` beacon through `/client-log` settles
/// it `ok`; a failure report for a pending attempt settles it `failed`.
#[tokio::test]
async fn a_first_frame_beacon_settles_the_start_its_direct_play_opened() {
    use crate::playstart::StartPhase;
    let (app, state, _runtime) = test_state_with_runtime().await;
    let admin = setup_admin(&app).await;
    let user = state
        .store
        .get_user_by_username("paul")
        .await
        .expect("user")
        .expect("paul")
        .id;
    let s = seed_content(&state).await;
    let ledger = std::sync::Arc::clone(&state.start_attempts);
    let response = app
        .clone()
        .oneshot(ranged(
            &format!("/api/v1/files/{}/direct?token={admin}", s.file),
            0,
            9,
        ))
        .await
        .expect("r");
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    // Opened on `note_playback_started`'s detached task.
    for _ in 0..200 {
        if ledger.phase(user, s.file).is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(
        matches!(ledger.phase(user, s.file), Some(StartPhase::Pending { .. })),
        "the direct-play GET opened no attempt: {:?}",
        ledger.phase(user, s.file)
    );
    let (status, _) = call(
        &app,
        post(
            "/api/v1/client-log",
            Some(&admin),
            json!({ "event": "ttff", "method": "direct_play", "ms": 900, "file_id": s.file }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(ledger.count("direct_play", "ok"), 1);
    assert_eq!(ledger.phase(user, s.file), Some(StartPhase::Playing));

    let other_file = s.file + 1_000;
    ledger.opened(
        user,
        other_file,
        None,
        "transcode",
        std::time::Instant::now(),
    );
    let (status, _) = call(
        &app,
        post(
            "/api/v1/client-log",
            Some(&admin),
            json!({ "level": "error", "event": "playback_error", "file_id": other_file }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(ledger.count("transcode", "failed"), 1);
}

/// G1: every create leaves one `start_attempt` row in the node-local
/// sidecar, keyed by the create's claim id (the request's `request_id`), and
/// the client's first-frame report settles the create it names. Two devices
/// of one viewer starting one title are two attempts, each settled by its own
/// session; the (viewer, file)-keyed ledger alone cannot tell them apart.
#[tokio::test]
async fn each_create_is_one_start_attempt_and_two_devices_on_a_title_are_two() {
    use super::test_agents::{CHROME_WINDOWS_UA, FIREFOX_WINDOWS_UA};
    use plurx_core::domain::PlaybackEventQuery;

    crate::transcode::require_ffmpeg();
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;
    prepare_vod_copy_fixture(&state, s.file, 16).await;
    let create = format!("/api/v1/files/{}/hls/sessions", s.file);
    let with_ua = |mut request: Request<Body>, ua: &'static str| {
        request.headers_mut().insert(
            axum::http::header::USER_AGENT,
            axum::http::HeaderValue::from_static(ua),
        );
        request
    };

    // A refusal with no code of its own is still a row, and says so.
    let (status, _) = call(
        &app,
        post(
            &create,
            Some(&admin),
            json!({ "playback_id": "   ", "request_id": "claim-refused" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let mut sessions = Vec::new();
    for (device, claim, ua) in [
        ("device-a", "claim-a", CHROME_WINDOWS_UA),
        ("device-b", "claim-b", FIREFOX_WINDOWS_UA),
    ] {
        let (status, session) = call(
            &app,
            with_ua(
                post(
                    &create,
                    Some(&admin),
                    json!({ "playback_id": device, "request_id": claim, "copy": true }),
                ),
                ua,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{session}");
        sessions.push(session["session_id"].as_str().expect("session").to_owned());
    }

    let rows_of = |event: &'static str| {
        let store = std::sync::Arc::clone(&state.store);
        async move {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let rows = store
                    .playback_events(&PlaybackEventQuery {
                        event: Some(event.to_owned()),
                        limit: 50,
                        ..PlaybackEventQuery::default()
                    })
                    .await
                    .expect("events");
                let expected = if event == "start_attempt" { 3 } else { 2 };
                if rows.len() >= expected || tokio::time::Instant::now() > deadline {
                    return rows;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }
    };
    let attempts = rows_of("start_attempt").await;
    assert_eq!(attempts.len(), 3, "one row per create, refused or not");
    let by_attempt = |rows: &[plurx_core::domain::PlaybackEvent], claim: &str| {
        rows.iter()
            .find(|row| row.attempt.as_deref() == Some(claim))
            .cloned()
            .unwrap_or_else(|| panic!("no row for attempt {claim}"))
    };
    let refused = by_attempt(&attempts, "claim-refused");
    assert_eq!(refused.reason.as_deref(), Some("http_400"));
    assert_eq!(refused.session_id, None);
    for (claim, session, agent) in [
        ("claim-a", &sessions[0], "Mozilla"),
        ("claim-b", &sessions[1], "Mozilla"),
    ] {
        let row = by_attempt(&attempts, claim);
        assert_eq!(row.reason, None, "a served create has no refusal");
        assert!(matches!(row.method.as_deref(), Some("vod" | "rolling")));
        assert_eq!(
            row.session_id,
            Some(crate::transcode::session_log_id(session)),
            "the row names the session it answered with"
        );
        assert_eq!(row.file_id, Some(s.file));
        let extra: serde_json::Value =
            serde_json::from_str(row.extra.as_deref().expect("extra")).expect("extra JSON");
        assert_eq!(extra["owner_node"], "test-node");
        assert!(extra["client_build"]
            .as_str()
            .expect("client_build")
            .starts_with(agent));
        assert!(extra["elapsed_ms"].is_u64() && extra["store_ms"].is_u64());
        assert!(
            extra["phases"].as_array().is_some_and(
                |phases| !phases.is_empty() && phases.iter().all(|p| p["name"].is_string())
            ),
            "{extra}"
        );
    }

    // Device B's picture arrives first, then A's: each settles its own create.
    for (session, ms) in [(&sessions[1], 4_200), (&sessions[0], 1_500)] {
        let (status, _) = call(
            &app,
            post(
                "/api/v1/client-log",
                Some(&admin),
                json!({
                    "level": "info", "event": "ttff", "file_id": s.file,
                    "session_id": session, "ms": ms, "reason": "cold-start",
                    "method": "remux", "attempt": "a1",
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    let presented = rows_of("start_presented").await;
    assert_eq!(presented.len(), 2);
    assert_eq!(by_attempt(&presented, "claim-a").ms, Some(1_500));
    assert_eq!(by_attempt(&presented, "claim-b").ms, Some(4_200));
    // The beacons themselves now carry the create's id, and keep the page's.
    let beacons = rows_of("ttff").await;
    let beacon = by_attempt(&beacons, "claim-b");
    let extra: serde_json::Value =
        serde_json::from_str(beacon.extra.as_deref().expect("beacon extra")).expect("JSON");
    assert_eq!(extra["client_attempt"], "a1");

    // The page the Activity tab reads joins them.
    let rows = super::activity_starts::local_page(
        &state.store,
        &state.node_id,
        None,
        25,
        crate::state::clock_ms(),
    )
    .await
    .expect("page");
    let outcomes = |claim: &str| {
        let row = rows.iter().find(|row| row.attempt == claim).expect("row");
        (row.outcome.clone(), row.ttff_ms)
    };
    assert_eq!(outcomes("claim-a"), ("presented".to_owned(), Some(1_500)));
    assert_eq!(outcomes("claim-b"), ("presented".to_owned(), Some(4_200)));
    assert_eq!(outcomes("claim-refused").0, "refused");
    for session in &sessions {
        state.transcode.stop_session(session, "test").await;
    }
}

/// Review 2 of G1 (B2, S5). A retry of a create that replays its owner's
/// session -- here on another ingress, which shares the cluster store but
/// not the first ingress's ledger -- is tagged like the publishing create,
/// so the first frame its client reports there settles it. And a direct
/// request that opens a start writes its own `start_attempt` row (route
/// `direct`), which the client's first frame settles too.
#[tokio::test]
async fn a_replayed_create_and_a_direct_start_are_settled_by_their_first_frame() {
    use plurx_core::domain::PlaybackEventQuery;

    crate::transcode::require_ffmpeg();
    let (app, state, _runtime) = test_state_with_runtime().await;
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;
    prepare_vod_copy_fixture(&state, s.file, 16).await;
    let ingress = |state: &AppState| {
        let mut other = state.clone();
        other.start_attempts = std::sync::Arc::new(crate::playstart::StartAttempts::new());
        router(other)
    };
    let rows_of = |event: &'static str, attempt: String| {
        let store = std::sync::Arc::clone(&state.store);
        async move {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let rows = store
                    .playback_events(&PlaybackEventQuery {
                        event: Some(event.to_owned()),
                        limit: 50,
                        ..PlaybackEventQuery::default()
                    })
                    .await
                    .expect("events");
                let found = rows
                    .into_iter()
                    .filter(|row| row.attempt.as_deref() == Some(attempt.as_str()))
                    .collect::<Vec<_>>();
                if !found.is_empty() || tokio::time::Instant::now() > deadline {
                    return found;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }
    };
    let ttff = |session: Option<&str>, ms: i64| {
        let mut body = json!({
            "level": "info", "event": "ttff", "file_id": s.file, "ms": ms,
            "reason": "cold-start", "method": "remux",
        });
        if let Some(session) = session {
            body["session_id"] = json!(session);
        }
        post("/api/v1/client-log", Some(&admin), body)
    };

    let create = format!("/api/v1/files/{}/hls/sessions", s.file);
    let body = json!({ "playback_id": "device-r", "request_id": "claim-r", "copy": true });
    let (status, first) = call(&app, post(&create, Some(&admin), body.clone())).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let session = first["session_id"].as_str().expect("session").to_owned();
    let retried = ingress(&state);
    let (status, replay) = call(&retried, post(&create, Some(&admin), body)).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(
        replay["session_id"], first["session_id"],
        "the retry replays the owner's session"
    );
    let (status, _) = call(&retried, ttff(Some(&session), 2_000)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let presented = rows_of("start_presented", "claim-r".to_owned()).await;
    assert_eq!(
        presented.iter().map(|row| row.ms).collect::<Vec<_>>(),
        [Some(2_000)],
        "the replayed create's first frame settles it on the ingress that answered it"
    );

    // A direct start, on an ingress that has seen nothing of this viewer.
    let direct = ingress(&state);
    let response = direct
        .clone()
        .oneshot(ranged(
            &format!("/api/v1/files/{}/direct?token={admin}", s.file),
            0,
            1_023,
        ))
        .await
        .expect("direct");
    assert!(response.status().is_success(), "{}", response.status());
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let started = loop {
        let rows = state
            .store
            .playback_events(&PlaybackEventQuery {
                event: Some("start_attempt".to_owned()),
                limit: 50,
                ..PlaybackEventQuery::default()
            })
            .await
            .expect("events");
        if let Some(row) = rows
            .into_iter()
            .find(|row| row.method.as_deref() == Some("direct"))
        {
            break row;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "a direct start writes its row"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    assert_eq!(started.session_id, None, "a direct start has no session");
    assert_eq!(started.file_id, Some(s.file));
    let attempt = started.attempt.clone().expect("attempt");
    // The direct player's report names no session of this server's.
    let (status, _) = call(&direct, ttff(None, 900)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let presented = rows_of("start_presented", attempt.clone()).await;
    assert_eq!(presented.len(), 1, "the direct start is settled");
    let rows = super::activity_starts::local_page(
        &state.store,
        &state.node_id,
        None,
        25,
        crate::state::clock_ms(),
    )
    .await
    .expect("page");
    let row = rows
        .iter()
        .find(|row| row.attempt == attempt)
        .expect("the direct row");
    assert_eq!(
        (row.route.as_deref(), row.outcome.as_str(), row.ttff_ms),
        (Some("direct"), "presented", Some(900))
    );
    state.transcode.stop_session(&session, "test").await;
}

/// C-08 M5 row 4: a start request the server answers with an error is a
/// refused start, on each of the three routes that begin one; a HEAD is
/// not a start.
#[tokio::test]
async fn a_start_request_the_server_refuses_is_a_refused_start() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;
    let ledger = std::sync::Arc::clone(&state.start_attempts);

    let (status, _) = call(
        &app,
        post(
            &format!("/api/v1/files/{}/hls/sessions", s.file),
            Some(&admin),
            json!({ "playback_id": "   " }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(ledger.count("unknown", "refused"), 1, "HLS create");

    let missing = s.file + 1_000;
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/files/{missing}/stream.mp4?token={admin}"))
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("r");
    assert!(response.status().is_client_error(), "{}", response.status());
    assert_eq!(ledger.count("remux", "refused"), 1, "stream.mp4");

    for method in ["HEAD", "GET"] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(format!("/api/v1/files/{missing}/direct?token={admin}"))
                    .body(Body::empty())
                    .expect("req"),
            )
            .await
            .expect("r");
        assert!(response.status().is_client_error(), "{}", response.status());
    }
    assert_eq!(ledger.count("direct_play", "refused"), 1, "direct GET only");

    // A catalogued file whose bytes are gone: the open fails.
    let path = state
        .store
        .get_file(s.file)
        .await
        .expect("file")
        .expect("seeded")
        .path;
    std::fs::remove_file(&path).expect("remove seeded media");
    let response = app
        .clone()
        .oneshot(ranged(
            &format!("/api/v1/files/{}/direct?token={admin}", s.file),
            0,
            9,
        ))
        .await
        .expect("r");
    assert!(!response.status().is_success(), "{}", response.status());
    assert_eq!(
        ledger.count("direct_play", "refused"),
        2,
        "direct open failure"
    );
}

/// C-08 M5 row 4: a scrape settles an attempt past its deadline, so an
/// idle node still reports the last start that was abandoned.
#[tokio::test]
async fn a_scrape_settles_a_start_past_its_deadline_as_cancelled() {
    let (app, state) = test_state();
    let ledger = std::sync::Arc::clone(&state.start_attempts);
    let long_ago = std::time::Instant::now()
        .checked_sub(crate::playstart::START_DEADLINE + std::time::Duration::from_secs(1))
        .expect("the monotonic clock is older than the start deadline");
    ledger.opened(7, 70, None, "remux", long_ago);
    assert_eq!(ledger.count("remux", "cancelled"), 0);
    let (status, _) = call_text(&app, get("/metrics", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ledger.count("remux", "cancelled"), 1);
    assert_eq!(ledger.phase(7, 70), None);
}

/// C-08 M5 row 4: a live progress beat keeps the viewer's play alive, so
/// a request after a long pause joins it instead of opening a start.
#[tokio::test]
async fn a_progress_beat_keeps_a_started_play_alive() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let user = state
        .store
        .get_user_by_username("paul")
        .await
        .expect("user")
        .expect("paul")
        .id;
    let s = seed_content(&state).await;
    let ledger = std::sync::Arc::clone(&state.start_attempts);
    let opened = std::time::Instant::now();
    ledger.opened(user, s.file, Some(s.movie), "direct_play", opened);
    ledger.client_event(user, s.file, "ttff", None, None, opened);
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let (status, body) = call(
        &app,
        post(
            &format!("/api/v1/items/{}/progress", s.movie),
            Some(&admin),
            json!({ "position_ms": 60_000, "duration_ms": 600_000 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let seen = ledger.last_seen(user, s.file).expect("play tracked");
    assert!(
        seen >= opened + std::time::Duration::from_millis(20),
        "the progress beat did not refresh the play"
    );
}

/// C-08 M5 row 3's denominator end to end: two live progress beats a
/// second apart credit the advance to the method the player names; an
/// offline replay (`recorded_at`) credits nothing.
#[tokio::test]
async fn live_progress_beats_credit_watched_seconds_to_the_named_method() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let uri = format!("/api/v1/items/{}/progress", seeded.movie);
    let before = crate::telemetry::watched_ms_for_test("transcode");
    for position in [60_000, 61_000] {
        let (status, body) = call(
            &app,
            post(
                &uri,
                Some(&admin),
                json!({ "position_ms": position, "duration_ms": 600_000, "method": "transcode" }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    }
    let credited = crate::telemetry::watched_ms_for_test("transcode") - before;
    assert!(
        (1_000..=1_100).contains(&credited),
        "two beats one second apart credited {credited} ms"
    );
    let replayed = crate::telemetry::watched_ms_for_test("transcode");
    let (status, _) = call(
        &app,
        post(
            &uri,
            Some(&admin),
            json!({ "position_ms": 62_000, "method": "transcode", "recorded_at": 1 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(crate::telemetry::watched_ms_for_test("transcode"), replayed);
}

/// The progress handler hands the ledger the durable row it read before
/// writing, so a beat that another node already credited is not credited
/// again here. The other node is played by a direct store write between
/// this node's two beats: this node then credits only the second since
/// that write, not the two seconds since its own last beat.
#[tokio::test]
async fn a_beat_after_another_nodes_write_credits_only_the_time_since_it() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let user = state
        .store
        .get_user_by_username("paul")
        .await
        .expect("admin lookup")
        .expect("admin user");
    let uri = format!("/api/v1/items/{}/progress", seeded.movie);
    let beat = |position: i64| {
        post(
            &uri,
            Some(&admin),
            json!({ "position_ms": position, "duration_ms": 600_000, "method": "transcode" }),
        )
    };
    let before = crate::telemetry::watched_ms_on_this_thread("transcode");
    let (status, body) = call(&app, beat(60_000)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Another node receives the next beat and commits it.
    state
        .store
        .put_progress(user.id, seeded.movie, 61_000, Some(600_000))
        .await
        .expect("the other node's commit");
    tokio::time::sleep(std::time::Duration::from_millis(1_200)).await;
    let (status, body) = call(&app, beat(62_000)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        crate::telemetry::watched_ms_on_this_thread("transcode") - before,
        1_000,
        "only the advance since the other node's beat is this node's to credit"
    );
}

#[tokio::test]
async fn client_telemetry_updates_the_matching_network_prior() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let user = state
        .store
        .get_user_by_username("paul")
        .await
        .expect("admin lookup")
        .expect("admin user");

    let report =
        |event: &'static str, bandwidth: i64, height: i64, detail: Option<&'static str>| {
            let mut request = post(
                "/api/v1/client-log",
                Some(&admin),
                json!({
                    "event": event,
                    "bandwidth": bandwidth,
                    "height": height,
                    "detail": detail,
                    "ua": "Safari"
                }),
            );
            request.headers_mut().insert(
                "x-forwarded-for",
                axum::http::HeaderValue::from_static("198.51.100.77"),
            );
            request.headers_mut().insert(
                axum::http::header::USER_AGENT,
                axum::http::HeaderValue::from_static(super::test_agents::SAFARI_MACOS_UA),
            );
            request
        };
    let credential_generation_str = plurx_core::domain::CredentialGeneration::derive(
        user.id,
        user.created_at,
        &user.password_hash,
    )
    .into_inner();
    let prior = || {
        state
            .store
            .network_prior(&credential_generation_str, "safari", "198.51.100.0/24")
    };

    let (status, _) = call(&app, report("ttff", 8_000, 1080, None)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    for _ in 0..100 {
        if prior()
            .await
            .expect("first prior lookup")
            .is_some_and(|prior| prior.sample_count == 1)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        prior()
            .await
            .expect("first prior lookup")
            .expect("first observation")
            .sustained_kbps,
        Some(8_000)
    );

    let (status, _) = call(&app, report("stall", 4_000, 720, Some("supply:empty"))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let mut updated = None;
    for _ in 0..100 {
        let current = prior().await.expect("updated prior lookup");
        if current
            .as_ref()
            .is_some_and(|prior| prior.sample_count == 2)
        {
            updated = current;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let updated = updated.expect("second observation");
    assert_eq!(updated.sustained_kbps, Some(7_000));
    assert_eq!(updated.worst_rung_height, Some(720));
}

#[tokio::test]
async fn authenticated_client_log_stays_bound_to_captured_credential_generation() {
    let (app, state) = test_state();
    let token = setup_admin(&app).await;
    let original = state
        .store
        .get_user_by_username("paul")
        .await
        .expect("original lookup")
        .expect("original user");
    let original_generation = plurx_core::domain::CredentialGeneration::derive(
        original.id,
        original.created_at,
        &original.password_hash,
    );

    const CAPTURE_MESSAGE: &str = "credential-generation-capture-race";
    let (captured, release) = system::pause_next_client_log_after_capture(CAPTURE_MESSAGE);
    let mut request = post(
        "/api/v1/client-log",
        Some(&token),
        json!({
            "event": "ttff",
            "message": CAPTURE_MESSAGE,
            "bandwidth": 9_000,
            "height": 1080
        }),
    );
    request.headers_mut().insert(
        "x-forwarded-for",
        axum::http::HeaderValue::from_static("198.51.100.88"),
    );
    request.headers_mut().insert(
        axum::http::header::USER_AGENT,
        axum::http::HeaderValue::from_static(super::test_agents::SAFARI_MACOS_UA),
    );
    let request = tokio::spawn({
        let app = app.clone();
        async move { call(&app, request).await }
    });
    captured
        .await
        .expect("request reached post-auth capture point");

    assert!(state
        .store
        .delete_user(original.id)
        .await
        .expect("delete user"));
    let replacement_hash =
        plurx_core::auth::hash_password("replacement-password").expect("replacement hash");
    let replacement = state
        .store
        .create_user("paul", &replacement_hash, true)
        .await
        .expect("replacement user");
    assert_eq!(replacement.id, original.id, "numeric id must be reused");
    let same_second_replacement_generation = plurx_core::domain::CredentialGeneration::derive(
        replacement.id,
        original.created_at,
        &replacement.password_hash,
    );
    assert_ne!(
        same_second_replacement_generation, original_generation,
        "the generation must distinguish replacement credentials even at the same second"
    );
    let replacement_generation = plurx_core::domain::CredentialGeneration::derive(
        replacement.id,
        replacement.created_at,
        &replacement.password_hash,
    );
    assert_ne!(replacement_generation, original_generation);

    release.send(()).expect("release captured request");
    let (status, _) = request.await.expect("request task");
    assert_eq!(status, StatusCode::NO_CONTENT);

    for _ in 0..3_000 {
        if state
            .store
            .network_prior(original_generation.as_str(), "safari", "198.51.100.0/24")
            .await
            .expect("old-generation lookup")
            .is_some()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        state
            .store
            .network_prior(original_generation.as_str(), "safari", "198.51.100.0/24",)
            .await
            .expect("old-generation lookup")
            .is_some(),
        "the in-flight event must remain under the authenticated generation"
    );
    assert!(
        state
            .store
            .network_prior(replacement_generation.as_str(), "safari", "198.51.100.0/24",)
            .await
            .expect("replacement-generation lookup")
            .is_none(),
        "the in-flight event must not contaminate the replacement generation"
    );
}

#[tokio::test]
async fn plex_facade_requires_a_valid_token() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let bare = |uri: &str| {
        app.clone().oneshot(
            Request::builder()
                .uri(uri)
                .body(Body::empty())
                .expect("req"),
        )
    };

    // Discovery stays public — clients must find the server before auth.
    let resp = bare("/identity").await.expect("resp");
    assert_eq!(resp.status(), StatusCode::OK, "identity must stay public");

    // A protected route with no token is rejected (previously served as admin):
    // metadata enumeration…
    let resp = bare("/library/sections").await.expect("resp");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    // …and raw media bytes — the auth-bypass that motivated this.
    let resp = bare("/library/parts/1/0/x").await.expect("resp");
    assert_eq!(
        resp.status(),
        StatusCode::UNAUTHORIZED,
        "no token must not stream files"
    );

    // A valid plurx token supplied as X-Plex-Token is accepted.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/library/sections")
                .header("x-plex-token", &admin)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "a valid token must be accepted"
    );
}

#[tokio::test]
async fn scan_status_requires_auth_and_reports_problems() {
    let (app, state) = test_app_with_state();
    let _worker = scan_worker(&state);
    // Unauthenticated → 401.
    let (status, _) = call(&app, get("/api/v1/scan/status", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let admin = setup_admin(&app).await;
    // Create a library pointing at a path that does not exist — the auto
    // work must stay available to another node and show this node's problem.
    let (status, lib) = call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "Movies", "kind": "movies", "paths": ["/definitely/not/here"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let lib_id = lib["id"].as_i64().expect("lib id").to_string();

    // Eligibility does not consume an attempt or claim successful completion.
    let mut last = Value::Null;
    for _ in 0..100 {
        let (status, body) = call(&app, get("/api/v1/scan/status", Some(&admin))).await;
        assert_eq!(status, StatusCode::OK);
        last = body[&lib_id].clone();
        if last["error"].as_str().is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(last["running"], true, "accepted work stays pending: {last}");
    assert_eq!(last["phase"], "queued");
    assert!(last["last_scan"].is_null(), "no scan has executed: {last}");
    assert!(
        last["error"].as_str().is_some_and(|error| error
            .contains("could not read library root /definitely/not/here")
            && error.contains("Waiting for a compatible worker")),
        "{last}"
    );
    let page = state
        .store
        .list_jobs(plurx_core::store::background_jobs::JobQuery {
            node_id: None,
            state: None,
            kind: Some(plurx_core::store::background_jobs::JobKind::LibraryScan),
            after_id: None,
            limit: 10,
        })
        .await
        .expect("durable job");
    assert_eq!(page.jobs.len(), 1);
    assert_eq!(
        page.jobs[0].failed_attempts, 0,
        "missing local mounts are not failed executions"
    );
    assert!(
        page.jobs[0].token.is_none(),
        "an unreadable node must not claim"
    );
}

#[tokio::test]
async fn browse_and_watch_progress() {
    let app = test_app();
    let token = setup_admin(&app).await;

    // Create a library, then seed an item directly via the store isn't
    // possible through the API, so exercise the empty responses + a
    // progress round-trip against a manually inserted item.
    let (_, lib) = call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&token),
            json!({ "name": "M", "kind": "movies", "paths": ["/tmp/none"] }),
        ),
    )
    .await;
    let lib_id = lib["id"].as_i64().expect("lib id");

    // Empty library lists cleanly.
    let (status, list) = call(
        &app,
        get(&format!("/api/v1/libraries/{lib_id}/items"), Some(&token)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["total"], 0);

    // Hubs and search are empty but well-formed.
    let (status, hubs) = call(&app, get("/api/v1/hubs", Some(&token))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(hubs["continue_watching"].is_array());
    let (status, _) = call(&app, get("/api/v1/search?q=nothing", Some(&token))).await;
    assert_eq!(status, StatusCode::OK);

    // Progress on a nonexistent item → 404.
    let (status, _) = call(
        &app,
        post(
            "/api/v1/items/999/progress",
            Some(&token),
            json!({ "position_ms": 1000 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn home_previews_are_authenticated_fixed_and_match_library_pages() {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary};

    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    assert_eq!(
        call(&app, get("/api/v1/home/previews", None)).await.0,
        StatusCode::UNAUTHORIZED
    );

    let seeded = seed_content(&state).await;
    let home = seed_home(&state).await;
    let empty = state
        .store
        .create_library(&NewLibrary {
            name: "Empty Preview Library".into(),
            kind: LibraryKind::Movies,
            paths: vec![std::path::PathBuf::from("/empty-preview")],
            anime: false,
        })
        .await
        .expect("empty library");
    let mut preview_movies = Vec::new();
    for index in 0..30 {
        let item = state
            .store
            .insert_item(&NewItem {
                library_id: seeded.lib,
                kind: ItemKind::Movie,
                parent_id: None,
                title: format!("Preview Movie {index:02}"),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("preview movie");
        preview_movies.push(item);
    }
    let watched_movie = *preview_movies.last().expect("preview movie id");
    let (status, _) = call(
        &app,
        post(
            &format!("/api/v1/items/{watched_movie}/progress"),
            Some(&admin),
            json!({ "position_ms": 1_000, "duration_ms": 10_000 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, admin_body) = call(&app, get("/api/v1/home/previews?limit=1", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{admin_body}");
    let libraries = admin_body["libraries"].as_array().expect("libraries");
    let empty_page = libraries
        .iter()
        .find(|page| page["library"]["id"] == empty.id)
        .expect("empty library remains visible");
    assert_eq!(empty_page["total"], 0);
    assert_eq!(empty_page["items"], json!([]));

    let movie_page = libraries
        .iter()
        .find(|page| page["library"]["id"] == seeded.lib)
        .expect("movie preview");
    assert_eq!(movie_page["items"].as_array().map(Vec::len), Some(24));
    assert_eq!(movie_page["total"], 32);
    let (_, ordinary) = call(
        &app,
        get(
            &format!("/api/v1/libraries/{}/items?sort=added&limit=24", seeded.lib),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(movie_page["items"], ordinary["items"]);
    assert_eq!(movie_page["total"], ordinary["total"]);
    let admin_movie = movie_page["items"]
        .as_array()
        .expect("movie items")
        .iter()
        .find(|item| item["id"] == watched_movie)
        .expect("seeded movie");
    assert!(admin_movie.get("watch").is_some());

    let home_page = libraries
        .iter()
        .find(|page| page["library"]["id"] == home.lib)
        .expect("home-video preview");
    let folder = home_page["items"]
        .as_array()
        .expect("home-video items")
        .iter()
        .find(|item| item["id"] == home.folder)
        .expect("root folder");
    assert_eq!(folder["child_count"], 2);

    call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({ "username": "previewer", "password": "longenough" }),
        ),
    )
    .await;
    let (_, login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "previewer", "password": "longenough" }),
        ),
    )
    .await;
    let viewer = login["token"].as_str().expect("viewer token").to_owned();
    let (status, viewer_body) = call(&app, get("/api/v1/home/previews", Some(&viewer))).await;
    assert_eq!(status, StatusCode::OK);
    let viewer_movie_page = viewer_body["libraries"]
        .as_array()
        .expect("viewer libraries")
        .iter()
        .find(|page| page["library"]["id"] == seeded.lib)
        .expect("viewer movie preview");
    let (_, viewer_ordinary) = call(
        &app,
        get(
            &format!("/api/v1/libraries/{}/items?sort=added&limit=24", seeded.lib),
            Some(&viewer),
        ),
    )
    .await;
    assert_eq!(viewer_movie_page["items"], viewer_ordinary["items"]);
    let viewer_movie = viewer_movie_page["items"]
        .as_array()
        .expect("viewer movie items")
        .iter()
        .find(|item| item["id"] == watched_movie)
        .expect("viewer seeded movie");
    assert!(viewer_movie.get("watch").is_none());

    assert_eq!(
        call(&app, post("/api/v1/auth/logout", Some(&viewer), json!({})),)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, get("/api/v1/home/previews", Some(&viewer)),)
            .await
            .0,
        StatusCode::UNAUTHORIZED,
        "token revocation must apply to the next preview request"
    );
}

#[tokio::test]
async fn sharing_connection_probe_reports_failure_preserves_consent_and_does_not_import() {
    use plurx_core::{
        config::SharingNetworkConfig,
        sharing::{ConnectionInvitation, Endpoint, Invitation, NetworkShare, SharingIdentity},
    };
    let (_, mut state) = test_app_with_state();
    state.sharing = Arc::new(crate::sharing::SharingManager::new(
        state.sharing.key.clone(),
        crate::test_temp_path(format!("sharing-probe-{}", uuid::Uuid::new_v4())),
        SharingNetworkConfig {
            // Missing host custody must fail closed rather than using an
            // ordinary network route, on every test host.
            require_host_egress_guard: true,
            ..Default::default()
        },
    ));
    let app = router(state.clone());
    let admin = setup_admin(&app).await;
    let invitation = Invitation {
        identity: SharingIdentity {
            server_id: uuid::Uuid::new_v4(),
            catalogue_epoch: uuid::Uuid::new_v4(),
            created_at_ms: crate::state::clock_ms(),
        },
        name: "Synthetic source".into(),
        endpoints: vec![Endpoint {
            ipv4: "100.101.102.103"
                .parse()
                .expect("synthetic tailnet address"),
            ipv6: None,
            ts_fqdn: "source.fixture.ts.net".into(),
            port: 32443,
            spki_sha256: "a".repeat(64),
        }],
        id: uuid::Uuid::new_v4(),
        secret: plurx_core::sharing::new_secret().expect("synthetic invitation secret"),
        expires_at_ms: crate::state::clock_ms() + 60_000,
    };
    let consent = "https://login.tailscale.com/admin/invite/synthetic_consent";
    let combined = ConnectionInvitation {
        invitation: invitation.encode().expect("synthetic invitation"),
        network: vec![NetworkShare {
            ts_fqdn: "source.fixture.ts.net".into(),
            invite_url: consent.into(),
        }],
    }
    .encode()
    .expect("synthetic combined invitation");
    for probe in [false, true] {
        let (status, response) = call(
            &app,
            post(
                "/api/v1/sharing/connection",
                Some(&admin),
                json!({"invitation":combined.expose(),"probe":probe}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(response["name"], "Synthetic source");
        assert_eq!(response["connected"], false);
        assert_eq!(response["network"][0]["invite_url"], consent);
        assert_eq!(
            response["connection_error"],
            if probe {
                json!("sharing_peer_unavailable")
            } else {
                Value::Null
            },
            "an attempted connection must distinguish failure from an unchecked invitation"
        );
        assert!(state
            .store
            .sharing_imports()
            .await
            .expect("imports")
            .is_empty());
        assert!(state
            .store
            .sharing_exports(None)
            .await
            .expect("exports")
            .is_empty());
    }
}

/// Runs only in a disposable namespace with an assigned CGNAT fixture IP.
/// The production endpoint validator, DNS, pinned dialer and both routers
/// remain in the path. This proves protocol recovery, not Tailscale topology.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires an isolated CGNAT network; run explicitly with PLURX_SHARING_FIXTURE_IP"]
async fn sharing_pinned_transport_recovers_committed_claim_and_rotation_after_restart() {
    use plurx_core::{
        config::{SharingEgressConfig, SharingNetworkConfig},
        sharing::{MutationOutcome, StoredImport},
        sharing_tls::{LiveNodeTls, SharingTlsListener},
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    let address: std::net::IpAddr = std::env::var("PLURX_SHARING_FIXTURE_IP")
        .expect("explicit disposable fixture address")
        .parse()
        .expect("numeric fixture address");
    assert!(plurx_core::sharing::is_tailnet_address(address));
    let temporary = tempfile::tempdir().expect("fixture TLS directory");
    let tls = Arc::new(
        LiveNodeTls::open(
            &temporary.path().join("tls"),
            crate::state::clock_ms() / 1000,
        )
        .expect("generated source TLS"),
    );
    let (pin, _) = tls.status().expect("public source pin");
    let socket = tokio::net::TcpListener::bind((address, 0))
        .await
        .expect("isolated source listener");
    let port = socket.local_addr().expect("fixture port").port();
    let acceptor = SharingTlsListener::new(socket, tls);
    let (source_app, source) = test_app_with_state();
    let source_admin = setup_admin(&source_app).await;
    let seeded = seed_content(&source).await;
    source
        .store
        .put_setting(plurx_core::store::keys::SHARING_ENABLED, "1")
        .await
        .expect("enable source");
    let endpoints = json!([{"ipv4":address.to_string(),"ipv6":null,
            "ts_fqdn":"source.fixture.ts.net","port":port,"spki_sha256":pin}]);
    assert_eq!(
        call(
            &source_app,
            put(
                "/api/v1/sharing/endpoints",
                Some(&source_admin),
                json!({"expected_revision":0,"endpoints":endpoints})
            )
        )
        .await
        .0,
        StatusCode::OK
    );
    let invitation = call(
        &source_app,
        post(
            "/api/v1/sharing/invitations",
            Some(&source_admin),
            // CGNAT/TLS connectivity is owned by this fixture, not a provider invitation.
            json!({"library_ids":[seeded.lib.to_string()],"include_network":false}),
        ),
    )
    .await;
    assert_eq!(invitation.0, StatusCode::OK);
    let peer_router = sharing::peer_router(source.clone());
    let lose_claim = Arc::new(AtomicBool::new(true));
    let lose_rotation = Arc::new(AtomicBool::new(true));
    let server = ScanWorker(tokio::spawn(async move {
        let mut connections = tokio::task::JoinSet::new();
        loop {
            let (stream, _) = tokio::select! {
                accepted = acceptor.accept() => accepted.expect("fixture TLS acceptance"),
                _ = connections.join_next(), if !connections.is_empty() => continue,
            };
            let router = peer_router.clone();
            let claim = lose_claim.clone();
            let rotation = lose_rotation.clone();
            connections.spawn(async move {
                let service =
                    hyper::service::service_fn(move |request: Request<hyper::body::Incoming>| {
                        let router = router.clone();
                        let claim = claim.clone();
                        let rotation = rotation.clone();
                        async move {
                            let drop_response = request.method() == "POST"
                                && match request.uri().path() {
                                    "/sharing/v1/claims" => claim.swap(false, Ordering::SeqCst),
                                    "/sharing/v1/grant/rotation" => {
                                        rotation.swap(false, Ordering::SeqCst)
                                    }
                                    _ => false,
                                };
                            let response = router
                                .oneshot(request.map(Body::new))
                                .await
                                .expect("source router");
                            if drop_response && response.status().is_success() {
                                // The router has committed, but Hyper sends no response.
                                return Err(std::io::Error::new(
                                    std::io::ErrorKind::ConnectionReset,
                                    "synthetic committed response loss",
                                ));
                            }
                            Ok::<_, std::io::Error>(response)
                        }
                    });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                    .await;
            });
        }
    }));
    let (_, mut recipient) = test_app_with_state();
    let network = SharingNetworkConfig {
        bind: "127.0.0.1:32444".parse().expect("unused listener config"),
        egress: SharingEgressConfig::LocalAddress { address },
        ..SharingNetworkConfig::default()
    };
    let restart = |state: &AppState| {
        Arc::new(crate::sharing::SharingManager::new(
            state.sharing.key.clone(),
            temporary.path().join("recipient-unused-tls"),
            network.clone(),
        ))
    };
    recipient.sharing = restart(&recipient);
    let recipient_app = router(recipient.clone());
    let recipient_admin = setup_admin(&recipient_app).await;
    recipient
        .store
        .put_setting(plurx_core::store::keys::SHARING_ENABLED, "1")
        .await
        .expect("enable recipient");
    let response = call(
        &recipient_app,
        post(
            "/api/v1/sharing/imports",
            Some(&recipient_admin),
            json!({"invitation":invitation.1["invitation"]}),
        ),
    )
    .await;
    assert_eq!(response.0, StatusCode::OK, "{response:?}");
    let id: uuid::Uuid = response.1["import"]["id"]
        .as_str()
        .expect("import ID")
        .parse()
        .expect("UUID");
    let load = |state: AppState| async move {
        state
            .store
            .sharing_import(id)
            .await
            .expect("durable read")
            .expect("retained import")
    };
    let claiming: StoredImport = load(recipient.clone()).await;
    assert_eq!(claiming.summary.state, "claiming");
    assert!(claiming.claim.is_some());
    assert_eq!(
        source
            .store
            .sharing_exports(None)
            .await
            .expect("committed claim")
            .len(),
        1
    );
    recipient
        .store
        .put_setting(
            plurx_core::store::keys::SERVER_NAME,
            "Recipient renamed after the ambiguous claim",
        )
        .await
        .expect("rename recipient");
    recipient.sharing = restart(&recipient);
    recipient
        .sharing
        .resume_import(&recipient, claiming)
        .await
        .expect("recover claim after restart");
    let pending = load(recipient.clone()).await;
    assert_eq!(pending.summary.state, "pending");
    assert!(pending.claim.is_none());
    let local = recipient
        .store
        .sharing_identity(crate::state::clock_ms())
        .await
        .expect("recipient identity");
    let before =
        crate::sharing::ImportCredential::open(&recipient.sharing, local.server_id, &pending)
            .expect("confirmed pending metadata");
    assert!(before.pending_expires_at_ms.is_some());
    let grants = source
        .store
        .sharing_exports(None)
        .await
        .expect("exact replay");
    assert_eq!(grants.len(), 1);
    assert_eq!(
        source
            .store
            .approve_share(grants[0].grant.id, 1, crate::state::clock_ms())
            .await
            .expect("source approval"),
        MutationOutcome::Applied
    );
    recipient.sharing = restart(&recipient);
    recipient
        .sharing
        .resume_import(&recipient, pending)
        .await
        .expect("recover approval");
    let active = load(recipient.clone()).await;
    assert_eq!(active.summary.state, "active");
    assert!(
        recipient
            .sharing
            .resume_rotation(&recipient, active, true)
            .await
            .is_err(),
        "source commits the rotation and loses its response"
    );
    assert!(recipient
        .store
        .sharing_import_rotation(id)
        .await
        .expect("pending replacement")
        .is_some());
    assert_eq!(
        source
            .store
            .sharing_exports(None)
            .await
            .expect("source generation")[0]
            .grant
            .credential_generation,
        2
    );
    recipient.sharing = restart(&recipient);
    recipient
        .sharing
        .resume_rotation(&recipient, load(recipient.clone()).await, false)
        .await
        .expect("recover rotation through old status-only authority");
    assert!(recipient
        .store
        .sharing_import_rotation(id)
        .await
        .expect("settled replacement")
        .is_none());
    let recovered = crate::sharing::ImportCredential::open(
        &recipient.sharing,
        local.server_id,
        &load(recipient.clone()).await,
    )
    .expect("recovered credential");
    assert_ne!(recovered.credential.expose(), before.credential.expose());
    assert_eq!(
        recovered.pending_expires_at_ms,
        before.pending_expires_at_ms
    );
    assert_eq!(
        source
            .store
            .sharing_exports(None)
            .await
            .expect("no duplicate grant")
            .len(),
        1
    );
    drop(server);
}

#[tokio::test]
async fn sharing_http_isolates_peer_routes_and_saves_without_readiness() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let peer = sharing::peer_router(state.clone());
    for path in [
        "/sharing/v1/identity",
        "/sharing/v2/identity",
        "/api/v1/users",
    ] {
        let response = peer
            .clone()
            .oneshot(get(path, None))
            .await
            .expect("private response");
        assert_eq!(response.headers()["cache-control"], "no-store", "{path}");
    }
    let response = app
        .clone()
        .oneshot(get("/api/v1/sharing/settings", None))
        .await
        .expect("private admin response");
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(
        call(&app, get("/sharing/v1/identity", None)).await.0,
        StatusCode::NOT_FOUND
    );
    for path in ["/api/v1/settings", "/api/v1/users", "/healthz", "/"] {
        assert_eq!(
            call(&peer, get(path, None)).await.0,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    let (status, body) = call(&peer, get("/sharing/v2/identity", None)).await;
    assert_eq!(status, StatusCode::UPGRADE_REQUIRED);
    assert_eq!(body["code"], "sharing_protocol_unsupported");
    assert_eq!(
        call(&peer, get("/sharing/v1/identity", None)).await.1["code"],
        "sharing_disabled"
    );
    let invitation = plurx_core::sharing::Invitation {
        identity: plurx_core::sharing::SharingIdentity {
            server_id: uuid::Uuid::new_v4(),
            catalogue_epoch: uuid::Uuid::new_v4(),
            created_at_ms: crate::state::clock_ms(),
        },
        name: "Unreachable synthetic source".into(),
        endpoints: vec![plurx_core::sharing::Endpoint {
            ipv4: "100.101.102.103"
                .parse()
                .expect("synthetic tailnet address"),
            ipv6: None,
            ts_fqdn: "source.fixture.ts.net".into(),
            port: 32443,
            spki_sha256: "a".repeat(64),
        }],
        id: uuid::Uuid::new_v4(),
        secret: plurx_core::sharing::new_secret().expect("synthetic invitation"),
        expires_at_ms: crate::state::clock_ms() + 60_000,
    }
    .encode()
    .expect("bounded invitation");
    let refused = call(
        &app,
        post(
            "/api/v1/sharing/imports",
            Some(&admin),
            json!({"invitation":invitation.expose()}),
        ),
    )
    .await;
    assert_eq!(refused.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(refused.1["code"], "sharing_disabled");
    assert!(state
        .store
        .sharing_imports()
        .await
        .expect("off cannot reserve an import")
        .is_empty());
    assert_eq!(
        call(
            &app,
            put("/api/v1/sharing/settings", None, json!({"enabled":true}))
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let (status, saved) = call(
        &app,
        put(
            "/api/v1/sharing/settings",
            Some(&admin),
            json!({"enabled":true}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["enabled"], true);
    assert_eq!(state.sharing.status().topology_qualification, "pending");
    let transport = call(&app, get("/api/v1/sharing/status", Some(&admin))).await;
    assert_eq!(transport.0, StatusCode::OK);
    assert_eq!(transport.1["node_id"], state.node_id);
    assert_eq!(transport.1["observation_scope"], "local_node");
    assert!(transport.1["observed_at_ms"]
        .as_i64()
        .is_some_and(|at| at > 0));
    assert_eq!(transport.1["serve"], "unknown");
    assert_eq!(transport.1["tailscale_node_key_expiry"], "unknown");
    let readiness = call(&app, get("/api/v1/developer/readiness", Some(&admin)))
        .await
        .1;
    let sharing = readiness["items"]
        .as_array()
        .expect("readiness items")
        .iter()
        .find(|item| item["id"] == "cinema_sharing")
        .expect("sharing advisory card");
    assert_eq!(sharing["setting"], "sharing_enabled");
    assert_eq!(sharing["requirements"][2]["status"], "unknown");
    for enabled in [false, true] {
        let saved = call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                json!({"sharing_enabled":enabled}),
            ),
        )
        .await;
        assert_eq!(saved.0, StatusCode::OK);
        assert_eq!(saved.1["sharing_enabled"], enabled);
        assert_eq!(
            call(&app, get("/api/v1/sharing/settings", Some(&admin)))
                .await
                .1["enabled"],
            enabled
        );
    }
    let identity = call(&peer, get("/sharing/v1/identity", None)).await;
    assert_eq!(identity.0, StatusCode::OK);
    assert!(identity.1.get("libraries").is_none());
    assert_eq!(
        call(&peer, get("/sharing/v1/grant", Some(&admin))).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &app,
            put(
                "/api/v1/sharing/settings",
                Some(&admin),
                json!({"enabled":false})
            )
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(&peer, get("/sharing/v1/identity", None)).await.1["code"],
        "sharing_disabled"
    );
}

#[tokio::test]
async fn sharing_http_assignment_snapshot_is_complete_private_and_admin_only() {
    use plurx_core::{secrets::SharingSecretPurpose, sharing::*};
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let identity = state.store.sharing_identity(1000).await.expect("identity");
    let id = uuid::Uuid::new_v4();
    let source = SharingIdentity {
        server_id: uuid::Uuid::new_v4(),
        catalogue_epoch: uuid::Uuid::new_v4(),
        created_at_ms: 1000,
    };
    let envelope = state
        .sharing
        .key
        .seal_sharing(
            SharingSecretPurpose::Credential,
            identity.server_id,
            id,
            "assignment fixture secret",
        )
        .expect("sealed");
    state
        .store
        .create_share_import(NewImport {
            id,
            source: source.clone(),
            source_name: "Assignment Source".into(),
            claim_id: uuid::Uuid::new_v4(),
            credential: envelope.clone(),
            claim_secret: state
                .sharing
                .key
                .seal_sharing(
                    SharingSecretPurpose::Claim,
                    identity.server_id,
                    id,
                    "assignment fixture invitation",
                )
                .expect("sealed claim"),
            endpoints: vec![Endpoint {
                ipv4: "100.101.102.103".parse().expect("address"),
                ipv6: None,
                ts_fqdn: "source.fixture.ts.net".into(),
                port: 32443,
                spki_sha256: "a".repeat(64),
            }],
            now_ms: 1000,
        })
        .await
        .expect("import");
    let path = format!("/api/v1/sharing/imports/{id}/assignments");
    let libraries_path = format!("/api/v1/sharing/imports/{id}/libraries");
    assert_eq!(
        call(&app, get(&libraries_path, None)).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, get(&path, None)).await.0,
        StatusCode::UNAUTHORIZED
    );
    let user = state
        .store
        .create_user("assignment-reader", "synthetic hash", false)
        .await
        .expect("user");
    let reader = "assignment-reader-token";
    state
        .store
        .create_token(&plurx_core::auth::hash_token(reader), user.id, None)
        .await
        .expect("reader token");
    assert_eq!(
        call(&app, get(&path, Some(reader))).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(&app, get(&libraries_path, Some(reader))).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(&app, get(&libraries_path, Some(&admin))).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let (status, empty) = call(&app, get(&path, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty["state"], "claiming");
    assert_eq!(empty["assignments"], json!([]));
    state
        .store
        .settle_share_claim(id, uuid::Uuid::new_v4(), true, 1001)
        .await
        .expect("active");
    state
        .store
        .assign_share_viewers(
            id,
            1,
            vec![Assignment {
                library_id: SourceId::parse("9007199254740993").expect("lossless"),
                user_id: user.id,
            }],
            1002,
        )
        .await
        .expect("assign");
    let response = app
        .clone()
        .oneshot(get(&path, Some(&admin)))
        .await
        .expect("response");
    assert_eq!(response.headers()["cache-control"], "no-store");
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("body");
    let value: Value = serde_json::from_slice(&bytes).expect("snapshot");
    assert_eq!(
        value,
        json!({"import_id":id,"server_id":source.server_id,"catalogue_epoch":source.catalogue_epoch,"lifecycle_generation":1,"expected_assignment_generation":2,"state":"active","assignments":[{"library_id":"9007199254740993","user_ids":[user.id]}]})
    );
    assert!(!String::from_utf8_lossy(&bytes).contains("assignment fixture"));
    assert_eq!(
        call(
            &app,
            get(
                &format!(
                    "/api/v1/sharing/imports/{}/assignments",
                    uuid::Uuid::new_v4()
                ),
                Some(&admin)
            )
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn sharing_http_rejects_secret_bearing_unknown_fields_and_oversized_claims() {
    let (_, state) = test_app_with_state();
    state
        .store
        .put_setting(plurx_core::store::keys::SHARING_ENABLED, "1")
        .await
        .expect("enable sharing");
    let peer = sharing::peer_router(state.clone());
    let secret = plurx_core::sharing::new_secret().expect("synthetic secret");
    let mut payload = json!({"invitation_id":uuid::Uuid::new_v4(),"invitation_secret":secret.expose(),"claim_id":uuid::Uuid::new_v4(),"recipient_server_id":uuid::Uuid::new_v4(),"recipient_name":"Fixture","grant_credential":secret.expose()});
    payload[secret.expose()] = json!("unknown secret authorization field");
    let response = call_text(&peer, post("/sharing/v1/claims", None, payload)).await;
    assert_eq!(response.0, StatusCode::BAD_REQUEST);
    assert!(!response.1.contains(secret.expose()));
    let request = Request::builder()
        .method("POST")
        .uri("/sharing/v1/claims")
        .body(Body::from("x".repeat(16 * 1024 + 1)))
        .expect("bounded request");
    assert_eq!(call(&peer, request).await.0, StatusCode::BAD_REQUEST);
    assert!(state
        .store
        .sharing_exports(None)
        .await
        .expect("no claims created")
        .is_empty());
}

#[tokio::test]
async fn sharing_http_claim_approval_rotation_and_pending_catalogue_denial() {
    use plurx_core::{secrets::Secret, sharing::Invitation};
    let storage = crate::test_tempdir().expect("private network storage");
    let (_, mut state) = test_app_with_state();
    state.sharing = Arc::new(crate::sharing::SharingManager::new(
        state.sharing.key.clone(),
        storage.path().join("sharing-tls"),
        Default::default(),
    ));
    let app = router(state.clone());
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let endpoints = json!([{"ipv4":"100.101.102.103","ipv6":null,"ts_fqdn":"source.fixture.ts.net","port":32443,"spki_sha256":"a".repeat(64)}]);
    assert_eq!(
        call(
            &app,
            put(
                "/api/v1/sharing/endpoints",
                Some(&admin),
                json!({"expected_revision":0,"endpoints":endpoints})
            )
        )
        .await
        .0,
        StatusCode::OK
    );
    for libraries in [
        json!([]),
        json!(["-1"]),
        json!([seeded.lib.to_string(), seeded.lib.to_string()]),
        json!(["9223372036854775807"]),
    ] {
        let response = call(
            &app,
            post(
                "/api/v1/sharing/invitations",
                Some(&admin),
                json!({"library_ids":libraries}),
            ),
        )
        .await;
        assert_eq!(response.0, StatusCode::BAD_REQUEST);
        assert_eq!(response.1["code"], "sharing_invalid_request");
    }
    // Production creates the node data directory before network storage.
    std::fs::create_dir_all(
        state
            .sharing
            .host_directory()
            .parent()
            .expect("node data directory"),
    )
    .expect("node data directory");
    // Combined external invitations are the production default. This owned
    // fixture has no provider authorization and must retain that refusal.
    let (status, denied) = call(
        &app,
        post(
            "/api/v1/sharing/invitations",
            Some(&admin),
            json!({"library_ids":[seeded.lib.to_string()]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        denied,
        json!({"code":"sharing_network_authorization_required","message":"sharing network authorization required"})
    );
    // The claim/approval/rotation contract below owns its endpoint manifest;
    // request the supported Cinema-only invitation without an external share.
    let (status, created) = call(
        &app,
        post(
            "/api/v1/sharing/invitations",
            Some(&admin),
            json!({"library_ids":[seeded.lib.to_string()],"include_network":false}),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "unexpected invitation code: {:?}",
        created.get("code")
    );
    let invitation = Invitation::parse(&Secret::from_cleartext(
        created["invitation"]
            .as_str()
            .expect("once-only invitation"),
    ))
    .expect("bounded invitation");
    call(
        &app,
        put(
            "/api/v1/sharing/settings",
            Some(&admin),
            json!({"enabled":true}),
        ),
    )
    .await;
    let peer = sharing::peer_router(state.clone());
    let credential = plurx_core::sharing::new_secret().expect("fixture grant");
    let request = json!({"invitation_id":invitation.id,"invitation_secret":invitation.secret.expose(),"claim_id":uuid::Uuid::new_v4(),"recipient_server_id":uuid::Uuid::new_v4(),"recipient_name":"Unverified fixture","grant_credential":credential.expose()});
    let first = call(&peer, post("/sharing/v1/claims", None, request.clone())).await;
    assert_eq!(first.0, StatusCode::OK);
    let replay = call(&peer, post("/sharing/v1/claims", None, request)).await;
    assert_eq!(first.1, replay.1);
    let grant_id = first.1["grant_id"].as_str().expect("grant ID");
    let peer_get = |path: &str, credential: &Secret| {
        Request::builder()
            .uri(path)
            .header(
                "authorization",
                format!("CinemaShare {}", credential.expose()),
            )
            .body(Body::empty())
            .expect("fixture peer request")
    };
    let pending = call(&peer, peer_get("/sharing/v1/grant", &credential)).await;
    assert_eq!(pending.1["state"], "pending");
    assert!(pending.1.get("library_ids").is_none());
    assert_eq!(
        call(&peer, peer_get("/sharing/v1/endpoints", &credential))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let approval_path = format!("/api/v1/sharing/exports/{grant_id}/approve");
    assert_eq!(
        call(
            &app,
            post(
                &approval_path,
                Some(&admin),
                json!({"expected_mutation_generation":1,"pairing_code":"0".repeat(16)})
            )
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(
            &app,
            post(
                &approval_path,
                Some(&admin),
                json!({"expected_mutation_generation":1,"pairing_code":pending.1["pairing_code"]})
            )
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(&peer, peer_get("/sharing/v1/endpoints", &credential))
            .await
            .0,
        StatusCode::OK
    );
    let replacement = plurx_core::sharing::new_secret().expect("replacement credential");
    let rotation = uuid::Uuid::new_v4();
    let request = Request::builder()
        .method("POST")
        .uri("/sharing/v1/grant/rotation")
        .header(
            "authorization",
            format!("CinemaShare {}", credential.expose()),
        )
        .body(Body::from(
            serde_json::to_vec(
                &json!({"request_id":rotation,"grant_credential":replacement.expose()}),
            )
            .expect("synthetic body"),
        ))
        .expect("rotation");
    assert_eq!(call(&peer, request).await.0, StatusCode::OK);
    assert_eq!(
        call(&peer, peer_get("/sharing/v1/grant", &credential))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let status_path = format!("/sharing/v1/grant/rotation/{rotation}?grant_id={grant_id}");
    assert_eq!(
        call(&peer, peer_get(&status_path, &credential)).await.1["confirmed"],
        true
    );
    assert_eq!(
        call(&peer, peer_get(&status_path, &replacement)).await.1["confirmed"],
        true
    );
    let active = call(&peer, peer_get("/sharing/v1/grant", &replacement)).await;
    assert_eq!(active.1["state"], "active");
    assert_eq!(active.1["credential_generation"], 2);
    assert_eq!(active.1["scope_generation"], 1);
    // The identity advertises the end route a receiver may use.
    let identity = call(&peer, get("/sharing/v1/identity", None)).await;
    assert!(identity.1["features"]
        .as_array()
        .expect("features")
        .iter()
        .any(|f| f == "grant_end_v1"));
    // The used invitation is no longer pending.
    let open = call(&app, get("/api/v1/sharing/invitations", Some(&admin))).await;
    assert_eq!(open.0, StatusCode::OK);
    assert_eq!(open.1["invitations"], json!([]));
    // Rename the recipient's local label with the expected current name.
    let name_path = format!("/api/v1/sharing/exports/{grant_id}/name");
    let renamed = call(
        &app,
        put(
            &name_path,
            Some(&admin),
            json!({"expected_name":"Unverified fixture","name":"  Riley  "}),
        ),
    )
    .await;
    assert_eq!(renamed.0, StatusCode::OK);
    let stale = call(
        &app,
        put(
            &name_path,
            Some(&admin),
            json!({"expected_name":"Unverified fixture","name":"Other"}),
        ),
    )
    .await;
    assert_eq!(stale.0, StatusCode::CONFLICT);
    let listed = call(&app, get("/api/v1/sharing/exports", Some(&admin))).await;
    assert_eq!(listed.1["exports"][0]["recipient_name"], "Riley");
    assert_eq!(listed.1["ended"], json!([]));
    // The recipient ends its own grant: no longer a row, shown once as a
    // notice, and the credential stops authorizing anything.
    let end = |credential: &Secret| {
        Request::builder()
            .method("POST")
            .uri("/sharing/v1/grant/end")
            .header(
                "authorization",
                format!("CinemaShare {}", credential.expose()),
            )
            .body(Body::empty())
            .expect("end request")
    };
    assert_eq!(
        call(&peer, end(&replacement)).await.1,
        json!({"ended":true})
    );
    assert_eq!(
        call(&peer, end(&replacement)).await.0,
        StatusCode::OK,
        "idempotent"
    );
    assert_eq!(
        call(
            &peer,
            end(&plurx_core::sharing::new_secret().expect("stranger"))
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&peer, peer_get("/sharing/v1/endpoints", &replacement))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let listed = call(&app, get("/api/v1/sharing/exports", Some(&admin))).await;
    assert_eq!(listed.1["exports"], json!([]));
    assert_eq!(listed.1["ended"][0]["recipient_name"], "Riley");
    // Dismissing the notice (DELETE) removes it from every list.
    let path = format!("/api/v1/sharing/exports/{grant_id}");
    assert_eq!(
        call(&app, delete(&path, Some(&admin))).await.0,
        StatusCode::OK
    );
    let listed = call(&app, get("/api/v1/sharing/exports", Some(&admin))).await;
    assert_eq!(listed.1["exports"], json!([]));
    assert_eq!(listed.1["ended"], json!([]));
    assert_eq!(
        call(&peer, peer_get("/sharing/v1/grant", &replacement))
            .await
            .1["state"],
        "revoked"
    );
}

// ---- seeded integration surface -----------------------------------------
// A router plus the AppState behind it, so a test can seed items/files
// straight through the store and then drive the real handlers end to end.
fn test_state_with_system(system: crate::state::SystemInfo) -> (Router, AppState) {
    let store = SqliteStore::open_in_memory().expect("store");
    let base = crate::test_temp_path(format!("plurx-it-{}", uuid::Uuid::new_v4()));
    let state = crate::test_state::new(
        "test".into(),
        Arc::new(store),
        test_dirs(&base),
        "test-node".into(),
        Default::default(),
        system,
        Arc::new(crate::logbuf::LogBuffer::new(64)),
    );
    (router(state.clone()), state)
}

fn test_state() -> (Router, AppState) {
    test_state_with_system(Default::default())
}

/// [`test_state`] holding a real node resource runtime, for a test whose
/// route serves finite VOD or a direct play (on Linux both open through the
/// runtime, as the daemon's state always holds one); keep the returned
/// fixture alive with the state.
async fn test_state_with_runtime() -> (Router, AppState, Option<crate::test_runtime::RealRuntime>) {
    let runtime = crate::test_runtime::for_finite_serving().await;
    let store = SqliteStore::open_in_memory().expect("store");
    let base = crate::test_temp_path(format!("plurx-it-{}", uuid::Uuid::new_v4()));
    let state = crate::test_state::new_with_runtime(
        "test".into(),
        Arc::new(store),
        test_dirs(&base),
        "test-node".into(),
        Default::default(),
        Default::default(),
        Arc::new(crate::logbuf::LogBuffer::new(64)),
        runtime
            .as_ref()
            .map(crate::test_runtime::RealRuntime::handle),
    );
    (router(state.clone()), state, runtime)
}

fn test_state_with_dv_disk_tools() -> (Router, AppState) {
    let store = SqliteStore::open_in_memory().expect("store");
    let base = crate::test_temp_path(format!("plurx-dv-api-{}", uuid::Uuid::new_v4()));
    let available = |command: &str, version: &str| crate::dv_disk::ToolCapability {
        command: command.to_owned(),
        version: Some(version.to_owned()),
        available: true,
        reason: None,
    };
    let system = crate::state::SystemInfo {
        dv_disk: crate::dv_disk::DvDiskCapabilities {
            available: true,
            dovi_tool: available("dovi_tool", "dovi_tool 2.3.3"),
            mkvmerge: available("mkvmerge", "mkvmerge v74.0.0"),
            reason: None,
        },
        ..Default::default()
    };
    let state = crate::test_state::new(
        "test".into(),
        Arc::new(store),
        test_dirs(&base),
        "test-node".into(),
        Default::default(),
        system,
        Arc::new(crate::logbuf::LogBuffer::new(64)),
    );
    (router(state.clone()), state)
}

async fn test_state_with_pgs_overlay() -> (Router, AppState) {
    let store = SqliteStore::open_in_memory().expect("store");
    let base = crate::test_temp_path(format!("plurx-pgs-api-{}", uuid::Uuid::new_v4()));
    let state = crate::test_state::new(
        "test".into(),
        Arc::new(store),
        test_dirs(&base),
        "test-node".into(),
        Default::default(),
        Default::default(),
        Arc::new(crate::logbuf::LogBuffer::new(64)),
    );
    state
        .store
        .put_setting(plurx_core::store::keys::PGS_OVERLAY, "1")
        .await
        .expect("enable the pgs overlay");
    (router(state.clone()), state)
}

#[tokio::test]
async fn dv_disk_admin_api_queues_once_and_reports_durable_progress() {
    use plurx_core::domain::{
        DolbyVisionFacts, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult,
    };

    let (app, state) = test_state_with_dv_disk_tools();
    let admin = setup_admin(&app).await;
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Dolby Vision discs".into(),
            kind: LibraryKind::Movies,
            paths: vec![std::path::PathBuf::from("/dv-api")],
            anime: false,
        })
        .await
        .expect("library");
    let movie = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Profile 7 API contract".into(),
            year: Some(2026),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("movie");
    let probe = ProbeResult {
        container: Some("mkv".into()),
        dolby_vision: DolbyVisionFacts {
            profile: Some(7),
            bl_compat_id: Some(6),
            el_present: Some(true),
            rpu_present: Some(true),
            ..Default::default()
        },
        ..Default::default()
    };
    let file = state
        .store
        .upsert_file(movie, "/dv-api/profile7.mkv", 8_000, 100, &probe)
        .await
        .expect("file");

    assert_eq!(
        call(&app, get("/api/v1/dv-conversions", None)).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, _) = call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({ "username": "viewer", "password": "longenough" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, viewer_login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "viewer", "password": "longenough" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{viewer_login}");
    let viewer = viewer_login["token"].as_str().expect("viewer token");
    assert_eq!(
        call(&app, get("/api/v1/dv-conversions", Some(viewer)))
            .await
            .0,
        StatusCode::FORBIDDEN,
        "recovery paths remain admin-only"
    );
    let (status, initial) = call(&app, get("/api/v1/dv-conversions", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{initial}");
    assert_eq!(initial["capabilities"]["available"], true);
    assert_eq!(initial["keep_original"], true);
    assert_eq!(initial["parallel"], 1);
    assert_eq!(initial["progress"]["eligible"], 1);
    assert!(initial["library_modes"][library.id.to_string()].is_null());
    assert_eq!(
        initial["progress_by_library"][library.id.to_string()]["eligible"],
        1
    );

    let file_uri = format!("/api/v1/files/{file}/dv-conversion");
    let (status, file_status) = call(&app, get(&file_uri, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{file_status}");
    assert_eq!(file_status["eligible"], true);
    assert!(file_status["conversion"].is_null());

    let mode_uri = format!("/api/v1/libraries/{}/dv-conversion", library.id);
    let library_queue_uri = format!("/api/v1/libraries/{}/dv-conversions", library.id);
    let (status, off_file) = call(&app, post(&file_uri, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{off_file}");
    assert_eq!(
        off_file["error"],
        plurx_core::store::DV_CONVERSION_MODE_DISABLED_REASON
    );
    let (status, off_library) = call(
        &app,
        post(
            &library_queue_uri,
            Some(&admin),
            json!({ "retry_failed": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{off_library}");
    assert_eq!(
        off_library["error"],
        plurx_core::store::DV_CONVERSION_MODE_DISABLED_REASON
    );

    let (status, mode) = call(
        &app,
        put(&mode_uri, Some(&admin), json!({ "mode": "manual" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{mode}");
    assert_eq!(mode["mode"], "manual");

    let (status, queued) = call(&app, post(&file_uri, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
    assert_eq!(queued["queued"], true);
    assert_eq!(queued["conversion"]["state"], "queued");
    let (status, manual_library) = call(
        &app,
        post(
            &library_queue_uri,
            Some(&admin),
            json!({ "retry_failed": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{manual_library}");
    assert_eq!(manual_library["queued"], 0);
    let (status, idempotent) = call(&app, post(&file_uri, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{idempotent}");
    assert_eq!(idempotent["queued"], false);
    assert!(state
        .store
        .mark_dv_conversion_failed(file, "controlled retry failure", 110)
        .await
        .expect("mark controlled conversion failure"));
    let rescanned = state
        .store
        .upsert_file(
            movie,
            "/dv-api/profile7.mkv",
            8_000,
            100,
            &ProbeResult {
                container: Some("mkv".into()),
                dolby_vision: DolbyVisionFacts {
                    profile: Some(8),
                    bl_compat_id: Some(1),
                    el_present: Some(false),
                    rpu_present: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .await
        .expect("rescan failed source as ineligible");
    assert_eq!(rescanned, file);
    let (status, ineligible_retry) = call(&app, post(&file_uri, Some(&admin), json!({}))).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{ineligible_retry}"
    );
    assert_eq!(
        ineligible_retry["error"],
        "file is not Dolby Vision Profile 7"
    );
    let rescanned = state
        .store
        .upsert_file(movie, "/dv-api/profile7.mkv", 8_000, 100, &probe)
        .await
        .expect("restore eligible retry source");
    assert_eq!(rescanned, file);
    let (status, retried) = call(&app, post(&file_uri, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{retried}");
    assert_eq!(retried["queued"], true);
    assert!(state
        .store
        .mark_dv_conversion_running(file, 8_000)
        .await
        .expect("mark conversion running"));
    assert!(state
        .store
        .mark_dv_conversion_verified(file, Some("fel"), 6_000)
        .await
        .expect("mark conversion verified"));
    let recovery_path =
        format!("/dv-api/.profile7.mkv.plurx-dv-{file}/replacement.p81.public-proof");
    assert!(state
        .store
        .begin_dv_recovery_guard(file, "api-guard-1", &recovery_path, 123,)
        .await
        .expect("record recovery guard intent"));

    let batch_uri = format!("/api/v1/dv-conversions?file_ids={file},9223372036854775807");
    let (status, batch) = call(&app, get(&batch_uri, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{batch}");
    assert_eq!(batch["eligible_by_file"][file.to_string()], true);
    assert_eq!(
        batch["conversions_by_file"][file.to_string()]["state"],
        "verified"
    );
    assert_eq!(batch["capabilities"]["available"], true);
    assert_eq!(batch["library_modes"][library.id.to_string()], "manual");
    assert_eq!(
        batch["conversions_by_file"][file.to_string()]["recovery_guard"]["state"],
        "intent"
    );
    assert_eq!(
        batch["conversions_by_file"][file.to_string()]["recovery_guard"]["recovery_path"],
        recovery_path
    );
    assert!(batch["eligible_by_file"]["9223372036854775807"].is_null());

    let read_max = plurx_core::store::DV_CONVERSION_LEDGER_READ_MAX;
    let repeated_at_limit = vec![file.to_string(); read_max].join(",");
    let (status, repeated_batch) = call(
        &app,
        get(
            &format!("/api/v1/dv-conversions?file_ids={repeated_at_limit}"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{repeated_batch}");
    assert_eq!(
        repeated_batch["conversions_by_file"]
            .as_object()
            .expect("bounded repeated-id response"),
        batch["conversions_by_file"]
            .as_object()
            .expect("ordinary batch response")
    );
    let repeated_over_limit = vec![file.to_string(); read_max + 1].join(",");
    let (status, repeated_overflow) = call(
        &app,
        get(
            &format!("/api/v1/dv-conversions?file_ids={repeated_over_limit}"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{repeated_overflow}");
    assert_eq!(
        repeated_overflow["error"],
        format!("file_ids accepts at most {read_max} ids")
    );
    let oversized_raw = "1".repeat(dv_disk::DV_CONVERSION_FILE_IDS_RAW_MAX + 1);
    let (status, oversized_raw_body) = call(
        &app,
        get(
            &format!("/api/v1/dv-conversions?file_ids={oversized_raw}"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{oversized_raw_body}");
    assert_eq!(
        oversized_raw_body["error"],
        format!(
            "file_ids accepts at most {} bytes",
            dv_disk::DV_CONVERSION_FILE_IDS_RAW_MAX
        )
    );
    for stuffed in [format!("{file},,{file}"), format!("{file},%20,%20{file}")] {
        let (status, empty_value) = call(
            &app,
            get(
                &format!("/api/v1/dv-conversions?file_ids={stuffed}"),
                Some(&admin),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{empty_value}");
        assert_eq!(
            empty_value["error"],
            "file_ids must not contain empty values"
        );
    }

    let (status, guarded_file) = call(&app, get(&file_uri, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{guarded_file}");
    assert_eq!(
        guarded_file["conversion"]["recovery_guard"]["guard_id"],
        "api-guard-1"
    );

    let (status, invalid_batch) =
        call(&app, get("/api/v1/dv-conversions?file_ids=0", Some(&admin))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_batch}");

    let (status, settings) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "dv_disk_keep_original": false,
                "dv_disk_convert_parallel": 2
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["dv_disk_keep_original"], false);
    assert_eq!(settings["dv_disk_convert_parallel"], 2);

    let (_, current) = call(&app, get("/api/v1/dv-conversions", Some(&admin))).await;
    assert_eq!(current["library_modes"][library.id.to_string()], "manual");
    assert_eq!(current["keep_original"], false);
    assert_eq!(current["parallel"], 2);
    assert_eq!(current["progress"]["verified"], 1);
    assert_eq!(current["recovery_guards"]["summary"]["intent"], 1);
    assert_eq!(current["recovery_guards"]["summary"]["orphaned"], 0);
    assert_eq!(current["recovery_guards"]["orphans"], json!([]));
    assert_eq!(
        current["recovery_guards"]["orphan_limit"],
        plurx_core::store::DV_RECOVERY_GUARD_READ_MAX
    );
    assert_eq!(current["recovery_guards"]["orphans_truncated"], false);

    assert_eq!(
        state
            .store
            .delete_files(&[file])
            .await
            .expect("delete guarded file"),
        1
    );
    let (status, orphaned) = call(&app, get("/api/v1/dv-conversions", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{orphaned}");
    assert_eq!(orphaned["recovery_guards"]["summary"]["orphaned"], 1);
    assert_eq!(
        orphaned["recovery_guards"]["orphans"][0]["guard_id"],
        "api-guard-1"
    );
    assert_eq!(
        orphaned["recovery_guards"]["orphans"][0]["source_path"],
        "/dv-api/profile7.mkv"
    );
    assert_eq!(
        orphaned["recovery_guards"]["orphans"][0]["recovery_path"],
        recovery_path
    );
}

#[tokio::test]
async fn dv_disk_settings_reject_invalid_parallel_before_changing_retention() {
    let (app, _) = test_state_with_dv_disk_tools();
    let admin = setup_admin(&app).await;

    let (status, body) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "dv_disk_keep_original": false,
                "dv_disk_convert_parallel": 9
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, settings) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["dv_disk_keep_original"], true);
    assert_eq!(settings["dv_disk_convert_parallel"], 1);
}

#[tokio::test]
async fn settings_reject_late_invalid_field_before_any_dv_policy_write() {
    let (app, _) = test_state_with_dv_disk_tools();
    let admin = setup_admin(&app).await;

    let (status, body) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "dv_disk_keep_original": false,
                "dv_disk_convert_parallel": 2,
                "stream_readrate": "not-a-number"
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, settings) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["dv_disk_keep_original"], true);
    assert_eq!(settings["dv_disk_convert_parallel"], 1);
}

#[tokio::test]
async fn dv_disk_queue_refuses_missing_tools_before_media_lookup() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let (status, body) = call(
        &app,
        post(
            "/api/v1/files/9223372036854775807/dv-conversion",
            Some(&admin),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|message| message.contains("library.dv_disk_convert unavailable")),
        "{body}"
    );
}

#[tokio::test]
async fn dv_disk_library_mutations_return_not_found_for_missing_library() {
    let (app, _) = test_state_with_dv_disk_tools();
    let admin = setup_admin(&app).await;
    let missing = 9_223_372_036_854_775_807_i64;

    let (status, body) = call(
        &app,
        put(
            &format!("/api/v1/libraries/{missing}/dv-conversion"),
            Some(&admin),
            json!({ "mode": "manual" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let (status, body) = call(
        &app,
        post(
            &format!("/api/v1/libraries/{missing}/dv-conversions"),
            Some(&admin),
            json!({ "retry_failed": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

#[tokio::test]
async fn reading_state_api_is_authenticated_revision_bound_and_ordered() {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};

    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Reading API Books".into(),
            kind: LibraryKind::Books,
            paths: vec![std::path::PathBuf::from("/reading-api")],
            anime: false,
        })
        .await
        .expect("books library");
    let book = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Book,
            parent_id: None,
            title: "Reading API Contract".into(),
            year: Some(2026),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("book");
    let file = state
        .store
        .upsert_file(
            book,
            "/reading-api/contract.epub",
            4_096,
            100,
            &ProbeResult::default(),
        )
        .await
        .expect("book file");
    let pdf = state
        .store
        .upsert_file(
            book,
            "/reading-api/contract.pdf",
            8_192,
            101,
            &ProbeResult::default(),
        )
        .await
        .expect("PDF file");

    let uri = format!("/api/v1/items/{book}/reading-state?file_id={file}");
    assert_eq!(
        call(&app, get(&uri, None)).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, empty) = call(&app, get(&uri, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert!(empty["state"].is_null());
    assert_eq!(empty["stale"], false);

    let put_uri = format!("/api/v1/items/{book}/reading-state");
    let (status, saved) = call(
        &app,
        put(
            &put_uri,
            Some(&admin),
            json!({
                "file_id": file,
                "revision": { "size": 4096, "mtime": 100 },
                "locator": {
                    "version": 1,
                    "href": "Text/chapter-3.xhtml#paragraph-2",
                    "locations": { "progression": 0.6, "totalProgression": 0.6 }
                },
                "progression": 0.6,
                "completed": false,
                "recorded_at": 200
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["file_id"], file);
    assert_eq!(saved["revision"], json!({ "size": 4096, "mtime": 100 }));
    assert_eq!(saved["progression"], 0.6);

    // An older offline close event returns the durable winner; it cannot
    // rewind the state saved by a newer device.
    let (status, winner) = call(
        &app,
        put(
            &put_uri,
            Some(&admin),
            json!({
                "file_id": file,
                "revision": { "size": 4096, "mtime": 100 },
                "locator": { "version": 1, "href": "Text/chapter-1.xhtml" },
                "progression": 0.1,
                "completed": false,
                "recorded_at": 100
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{winner}");
    assert_eq!(winner["progression"], 0.6);
    assert_eq!(
        winner["locator"]["href"],
        "Text/chapter-3.xhtml#paragraph-2"
    );

    let (status, detail) = call(&app, get(&format!("/api/v1/items/{book}"), Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["reading"]["progression"], 0.6);
    let pdf_dto = detail["files"]
        .as_array()
        .expect("book files")
        .iter()
        .find(|entry| entry["id"] == pdf)
        .expect("PDF DTO");
    assert_eq!(pdf_dto["reader"]["format"], "pdf");
    assert_eq!(pdf_dto["reader"]["apple"]["online"], "read");
    assert_eq!(pdf_dto["reader"]["apple"]["offline"], "unavailable");
    assert_eq!(
        pdf_dto["reader_revision"],
        json!({ "size": 8192, "mtime": 101 })
    );

    let (status, conflict) = call(
        &app,
        put(
            &put_uri,
            Some(&admin),
            json!({
                "file_id": file,
                "revision": { "size": 4097, "mtime": 100 },
                "locator": { "version": 1, "href": "chapter.xhtml" },
                "progression": 0.7,
                "completed": false
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");

    let same_file = state
        .store
        .upsert_file(
            book,
            "/reading-api/contract.epub",
            4_100,
            101,
            &ProbeResult::default(),
        )
        .await
        .expect("replace revision");
    assert_eq!(same_file, file);
    let (status, stale) = call(&app, get(&uri, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{stale}");
    assert_eq!(stale["stale"], true);
    assert!(stale["state"].is_null(), "{stale}");
    let (_, detail) = call(&app, get(&format!("/api/v1/items/{book}"), Some(&admin))).await;
    assert!(detail["reading"].is_null(), "{detail}");

    let (status, current) = call(
        &app,
        put(
            &put_uri,
            Some(&admin),
            json!({
                "file_id": file,
                "revision": { "size": 4100, "mtime": 101 },
                "locator": { "version": 1, "href": "Text/chapter-4.xhtml" },
                "progression": 1.0,
                "completed": true,
                "recorded_at": 50
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{current}");
    assert_eq!(current["completed"], true);
    assert_eq!(current["updated_at"], 50);

    assert_eq!(
        call(&app, delete(&uri, Some(&admin))).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(&app, delete(&uri, Some(&admin))).await.0,
        StatusCode::NO_CONTENT,
        "deletion is idempotent"
    );
    assert!(call(&app, get(&uri, Some(&admin))).await.1["state"].is_null());
}

#[tokio::test]
async fn reading_state_api_rejects_non_books_invalid_locators_and_large_bodies() {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};

    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Reading Validation Books".into(),
            kind: LibraryKind::Books,
            paths: vec![std::path::PathBuf::from("/reading-validation")],
            anime: false,
        })
        .await
        .expect("books library");
    let mut items = Vec::new();
    for (kind, name, extension) in [
        (ItemKind::Book, "Text", "epub"),
        (ItemKind::Audiobook, "Audio", "m4b"),
    ] {
        let item = state
            .store
            .insert_item(&NewItem {
                library_id: library.id,
                kind,
                parent_id: None,
                title: name.into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let file = state
            .store
            .upsert_file(
                item,
                &format!("/reading-validation/{name}.{extension}"),
                100,
                10,
                &ProbeResult::default(),
            )
            .await
            .expect("file");
        items.push((item, file));
    }
    let (book, book_file) = items[0];
    let (audio, audio_file) = items[1];
    let payload = |locator: Value, progression: f64| {
        json!({
            "file_id": book_file,
            "revision": { "size": 100, "mtime": 10 },
            "locator": locator,
            "progression": progression,
            "completed": false
        })
    };

    for locator in [
        json!({ "version": 2, "href": "chapter.xhtml" }),
        json!({ "version": 1, "href": "../secret" }),
        json!({ "version": 1, "href": "https://example.com/chapter" }),
        json!({
            "version": 1,
            "href": "chapter.xhtml",
            "locations": { "progression": 1.1 }
        }),
    ] {
        let (status, body) = call(
            &app,
            put(
                &format!("/api/v1/items/{book}/reading-state"),
                Some(&admin),
                payload(locator, 0.5),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    assert_eq!(
        call(
            &app,
            put(
                &format!("/api/v1/items/{book}/reading-state"),
                Some(&admin),
                payload(json!({ "version": 1, "href": "chapter.xhtml" }), 1.1),
            ),
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );

    let (status, body) = call(
        &app,
        put(
            &format!("/api/v1/items/{audio}/reading-state"),
            Some(&admin),
            json!({
                "file_id": audio_file,
                "revision": { "size": 100, "mtime": 10 },
                "locator": { "version": 1, "href": "chapter.xhtml" },
                "progression": 0.5,
                "completed": false
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let oversized = "x".repeat(70 * 1024);
    let (status, _) = call(
        &app,
        put(
            &format!("/api/v1/items/{book}/reading-state"),
            Some(&admin),
            payload(json!({ "version": 1, "href": oversized }), 0.5),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

fn write_epub_fixture(path: &std::path::Path) {
    let file = std::fs::File::create(path).expect("EPUB fixture file");
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, body) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="OEBPS/book.opf"/></rootfiles></container>"#,
        ),
        (
            "OEBPS/book.opf",
            r#"<package><metadata><title>HTTP Proof</title></metadata><manifest><item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/><item id="chapter" href="Text/chapter.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="chapter"/></spine></package>"#,
        ),
        (
            "OEBPS/nav.xhtml",
            r#"<html xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="toc"><ol><li><a href="Text/chapter.xhtml">Chapter</a></li></ol></nav></body></html>"#,
        ),
        (
            "OEBPS/Text/chapter.xhtml",
            r#"<html><body><script>fetch('https://example.com/leak')</script><h1>Chapter</h1></body></html>"#,
        ),
    ] {
        writer
            .start_file(name, options)
            .expect("EPUB fixture entry");
        writer
            .write_all(body.as_bytes())
            .expect("EPUB fixture bytes");
    }
    writer.finish().expect("finish EPUB fixture");
}

#[tokio::test]
async fn publication_api_is_authenticated_scoped_and_script_network_closed() {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};

    let directory = crate::test_tempdir().expect("publication directory");
    let path = directory.path().join("proof.epub");
    write_epub_fixture(&path);
    let metadata = std::fs::metadata(&path).expect("EPUB metadata");
    let size = i64::try_from(metadata.len()).expect("fixture size");
    let mtime = metadata
        .modified()
        .expect("fixture mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("fixture after epoch")
        .as_secs() as i64;

    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Publication API Books".into(),
            kind: LibraryKind::Books,
            paths: vec![directory.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("books library");
    let item = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Book,
            parent_id: None,
            title: "HTTP Proof".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("book");
    let file = state
        .store
        .upsert_file(
            item,
            &path.to_string_lossy(),
            size,
            mtime,
            &ProbeResult::default(),
        )
        .await
        .expect("book file");
    let open_uri = format!("/api/v1/files/{file}/publication");
    assert_eq!(
        call(&app, post(&open_uri, None, json!({}))).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, opened) = call(&app, post(&open_uri, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{opened}");
    assert_eq!(opened["publication"]["metadata"]["title"], "HTTP Proof");
    assert_eq!(opened["publication"]["toc"][0]["title"], "Chapter");
    assert_eq!(opened["limits"]["entries"], 20_000);
    assert_eq!(opened["limits"]["concurrent_resource_reads"], 8);
    assert_eq!(opened["limits"]["resource_chunk_bytes"], 65_536);

    let resource_uri = format!(
        "{}OEBPS/Text/chapter.xhtml",
        opened["resource_base"].as_str().expect("resource base")
    );
    let response = app
        .clone()
        .oneshot(get(&resource_uri, None))
        .await
        .expect("publication resource");
    assert_eq!(response.status(), StatusCode::OK);
    let csp = response
        .headers()
        .get("content-security-policy")
        .and_then(|value| value.to_str().ok())
        .expect("resource CSP");
    assert!(csp.contains("script-src 'none'"), "{csp}");
    assert!(csp.contains("connect-src 'none'"), "{csp}");
    assert!(csp.contains("img-src 'self' data:"), "{csp}");
    assert!(response.headers().get("content-length").is_some());
    assert!(response.headers().get("referrer-policy").is_some());
    let resource_body = response
        .into_body()
        .collect()
        .await
        .expect("streamed publication body")
        .to_bytes();
    assert!(
        resource_body
            .windows(b"<h1>Chapter</h1>".len())
            .any(|window| window == b"<h1>Chapter</h1>"),
        "the decompressed resource must reach the HTTP body"
    );

    call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({ "username": "reader", "password": "longenough" }),
        ),
    )
    .await;
    let (_, login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({ "username": "reader", "password": "longenough" }),
        ),
    )
    .await;
    let reader = login["token"].as_str().expect("reader token").to_owned();
    let session = opened["session_id"].as_str().expect("session id");
    assert_eq!(
        call(
            &app,
            delete_req(&format!("/api/v1/publication/{session}"), Some(&reader),),
        )
        .await
        .0,
        StatusCode::NOT_FOUND,
        "a different user must not discover or revoke the capability"
    );
    assert_eq!(
        app.clone()
            .oneshot(get(&resource_uri, None))
            .await
            .expect("publication resource after foreign close")
            .status(),
        StatusCode::OK
    );

    // A capability is bound to the exact bytes that were parsed. Even a
    // still-valid session must not blend a new ZIP revision with the old
    // manifest.
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("reopen EPUB")
        .write_all(b"changed")
        .expect("replace EPUB revision");
    assert_eq!(
        app.clone()
            .oneshot(get(&resource_uri, None))
            .await
            .expect("changed resource")
            .status(),
        StatusCode::CONFLICT
    );

    assert_eq!(
        call(
            &app,
            delete_req(&format!("/api/v1/publication/{session}"), Some(&admin)),
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.oneshot(get(&resource_uri, None))
            .await
            .expect("closed resource")
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn offline_package_api_is_idempotent_owned_and_stable_before_production() {
    use plurx_core::domain::{
        AudioStream, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult, SubtitleStream,
    };
    use plurx_core::transcode::EffectiveRateControl;

    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let source_dir = crate::test_tempdir().expect("source");
    let source = source_dir.path().join("movie.mkv");
    std::fs::write(&source, b"offline fixture").expect("source bytes");
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Offline".into(),
            kind: LibraryKind::Movies,
            paths: vec![source_dir.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    let movie = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Flight".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("movie");
    let file_id = state
        .store
        .upsert_file(
            movie,
            &source.to_string_lossy(),
            15,
            7,
            &ProbeResult {
                duration_ms: Some(90_000),
                container: Some("mkv".into()),
                video_codec: Some("hevc".into()),
                width: Some(1920),
                height: Some(1080),
                audio_streams: vec![AudioStream {
                    index: 0,
                    codec: "truehd".into(),
                    language: Some("eng".into()),
                    default: true,
                    ..Default::default()
                }],
                subtitle_streams: vec![
                    SubtitleStream {
                        index: 0,
                        codec: "hdmv_pgs_subtitle".into(),
                        language: Some("eng".into()),
                        forced: true,
                        ..Default::default()
                    },
                    SubtitleStream {
                        index: 1,
                        codec: "subrip".into(),
                        language: Some("eng".into()),
                        ..Default::default()
                    },
                ],
                raw_json: Some("{}".into()),
                ..Default::default()
            },
        )
        .await
        .expect("file");

    let (status_code, options) = call(
        &app,
        get(
            &format!("/api/v1/files/{file_id}/offline-options"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status_code, StatusCode::OK, "{options}");
    assert_eq!(options["recommended_subtitle_index"], Value::Null);
    assert_eq!(options["subtitles"][0]["offline_mode"], "unavailable");
    assert_eq!(options["subtitles"][1]["offline_mode"], "native");

    let request_id = uuid::Uuid::new_v4().to_string();
    let create = || {
        post(
            &format!("/api/v1/files/{file_id}/offline-packages"),
            Some(&admin),
            json!({
                "request_id": request_id.clone(),
                "height": 720,
                "audio_index": 0,
                "subtitle_index": 1
            }),
        )
    };
    let (status_code, first) = call(&app, create()).await;
    assert_eq!(status_code, StatusCode::ACCEPTED, "{first}");
    assert_eq!(first["state"], "queued");
    let package_id = first["id"].as_str().expect("package id").to_owned();

    // Rate control is server policy, not part of the client's idempotent
    // request. A lost create response retried after an administrator flips
    // that policy must recover the original package and its first-write
    // snapshot, never conflict or silently retarget it.
    // Do not drive the public settings probe after queueing encoder work:
    // that endpoint deliberately returns 409 unless the node is idle, so
    // doing so races the package worker this test just woke. This scenario
    // needs only a different durable and effective policy before the
    // idempotent retry; publish that state through the test boundary.
    state
        .store
        .put_settings(&[
            (plurx_core::store::keys::TRANSCODE_RATE_MODE, "quality"),
            (plurx_core::store::keys::TRANSCODE_QUALITY, "22"),
        ])
        .await
        .expect("change the durable rate-control policy");
    let selected = state.transcode.test_publish_supported_quality(22).await;
    assert_eq!(
        state.transcode.effective_rate_control(selected),
        EffectiveRateControl::Qvbr { quality: 22 },
        "the retry must be made under a different effective server policy"
    );

    let (status_code, retry) = call(&app, create()).await;
    assert_eq!(status_code, StatusCode::ACCEPTED, "{retry}");
    assert_eq!(retry["id"], package_id);
    assert_eq!(
        state
            .store
            .offline_package_for_user(&package_id, 1)
            .await
            .expect("retry lookup")
            .expect("original package")
            .effective_rate_control,
        "vbr"
    );

    let (status_code, activity) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    assert_eq!(status_code, StatusCode::OK, "{activity}");
    assert_eq!(activity["offline"][0]["kind"], "prepare");
    assert_eq!(activity["offline"][0]["title"], "Flight");
    assert_eq!(activity["offline"][0]["state"], "queued");
    assert_eq!(activity["offline"][0]["user"], "paul");
    assert_eq!(activity["offline"][0]["id"], package_id);

    let (status_code, second) = call(
        &app,
        post(
            &format!("/api/v1/files/{file_id}/offline-packages"),
            Some(&admin),
            json!({
                "request_id": uuid::Uuid::new_v4().to_string(),
                "height": 720,
                "audio_index": 0,
                "subtitle_index": 1
            }),
        ),
    )
    .await;
    assert_eq!(status_code, StatusCode::ACCEPTED, "{second}");
    let second_id = second["id"].as_str().expect("second package id");
    assert_eq!(
        call(
            &app,
            delete(&format!("/api/v1/activity/offline/{second_id}"), None),
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED,
    );
    assert_eq!(
        call(
            &app,
            delete(
                &format!("/api/v1/activity/offline/{second_id}"),
                Some(&admin),
            ),
        )
        .await
        .0,
        StatusCode::OK,
    );
    assert!(state
        .store
        .offline_package_for_user(second_id, 1)
        .await
        .expect("cancelled lookup")
        .is_none());
    assert!(state
        .store
        .offline_package_for_user(&package_id, 1)
        .await
        .expect("unrelated lookup")
        .is_some());

    let (status_code, summary) = call(&app, get("/api/v1/activity", Some(&admin))).await;
    assert_eq!(status_code, StatusCode::OK, "{summary}");
    assert!(summary
        .as_array()
        .is_some_and(|rows| rows.iter().any(|row| {
            row["kind"] == "offline_prepare" && row["label"] == "Preparing offline · Flight"
        })));

    state
        .refresh_store_metrics()
        .await
        .expect("refresh Store-backed metrics snapshot");
    let (status_code, metrics) = call_text(&app, get("/metrics", None)).await;
    assert_eq!(status_code, StatusCode::OK);
    assert!(metrics.contains("plurx_offline_packages{state=\"queued\"} 1"));
    assert!(metrics.contains("plurx_offline_requests_total{height=\"720\"} 2"));
    assert!(metrics.contains("plurx_cache_protected_entries{reason=\"active_playback\"} 0"));
    assert!(metrics.contains("# TYPE plurx_store_operation_seconds histogram"));
    assert!(
        metrics.contains("plurx_store_operations_total{class=\"authority_read\",outcome=\"ok\"}")
    );
    assert!(metrics.contains("plurx_raft_metric_sample_valid{source=\"local\"} 0"));
    assert!(!metrics.contains("plurx_raft_commit_index"));
    assert!(
        !metrics.contains("Flight"),
        "titles must never become labels"
    );
    assert!(
        !metrics.contains(&package_id),
        "package ids must never become labels"
    );

    let (status_code, conflict) = call(
        &app,
        post(
            &format!("/api/v1/files/{file_id}/offline-packages"),
            Some(&admin),
            json!({
                "request_id": request_id.clone(),
                "height": 480,
                "audio_index": 0,
                "subtitle_index": 1
            }),
        ),
    )
    .await;
    assert_eq!(status_code, StatusCode::CONFLICT, "{conflict}");
    assert_eq!(conflict["code"], "request_conflict");

    let (status_code, _) = call(
        &app,
        get(&format!("/api/v1/offline/packages/{package_id}"), None),
    )
    .await;
    assert_eq!(status_code, StatusCode::UNAUTHORIZED);

    let token = "a".repeat(64);
    let (status_code, lease) = call(
        &app,
        put(
            &format!("/api/v1/offline/packages/{package_id}/lease"),
            Some(&admin),
            json!({ "token": token }),
        ),
    )
    .await;
    assert_eq!(status_code, StatusCode::CONFLICT, "{lease}");
    assert_eq!(lease["code"], "package_not_ready");

    let cache_relative = "te/test-recipe";
    let cache_dir = state.cache_dir.join(cache_relative);
    tokio::fs::create_dir_all(&cache_dir)
        .await
        .expect("cache dir");
    tokio::fs::write(cache_dir.join("index.m3u8"), b"#EXTM3U\n#EXT-X-ENDLIST\n")
        .await
        .expect("playlist");
    state
        .store
        .claim_cache_entry("test-recipe", file_id, 7, &state.node_id, cache_relative)
        .await
        .expect("cache claim");
    state
        .store
        .complete_cache_entry("test-recipe", &state.node_id, 24, None)
        .await
        .expect("complete cache");
    let claimed = state
        .store
        .claim_next_offline_package(&state.node_id)
        .await
        .expect("claim package")
        .expect("queued package");
    assert!(state
        .store
        .set_offline_package_recipe(
            &package_id,
            &state.node_id,
            claimed.claim_generation,
            "test-recipe",
        )
        .await
        .expect("bind recipe"));
    assert!(state
        .store
        .mark_offline_package_ready(
            &package_id,
            &state.node_id,
            claimed.claim_generation,
            "test-recipe",
            15,
            90_000,
        )
        .await
        .expect("mark ready"));
    let (status_code, lease) = call(
        &app,
        put(
            &format!("/api/v1/offline/packages/{package_id}/lease"),
            Some(&admin),
            json!({ "token": "a".repeat(64) }),
        ),
    )
    .await;
    assert_eq!(status_code, StatusCode::CREATED, "{lease}");

    state
        .store
        .put_setting(plurx_core::store::keys::OFFLINE_ENABLED, "0")
        .await
        .expect("disable offline");
    let (status_code, disabled) = call_text(
        &app,
        get(
            &format!("/api/v1/offline/media/{}/index.m3u8", "a".repeat(64)),
            None,
        ),
    )
    .await;
    assert_eq!(status_code, StatusCode::SERVICE_UNAVAILABLE, "{disabled}");
    state
        .store
        .put_setting(plurx_core::store::keys::OFFLINE_ENABLED, "1")
        .await
        .expect("enable offline");

    let eviction = state.transcode.begin_cache_eviction_for_test("test-recipe");
    let (status_code, _) = call_text(
        &app,
        get(
            &format!("/api/v1/offline/media/{}/index.m3u8", "a".repeat(64)),
            None,
        ),
    )
    .await;
    assert_eq!(
        status_code,
        StatusCode::GONE,
        "an offline read entered while orphan cleanup owned its recipe"
    );
    drop(eviction);
    state.offline.record_transfer(&package_id, 7);
    let (status_code, activity) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    assert_eq!(status_code, StatusCode::OK, "{activity}");
    assert_eq!(activity["offline"][0]["kind"], "send");
    assert_eq!(activity["offline"][0]["bytes_sent"], 7);

    for attempt in ["first completion", "idempotent retry"] {
        let (status_code, body) = call(
            &app,
            post(
                &format!("/api/v1/offline/packages/{package_id}/complete"),
                Some(&admin),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status_code, StatusCode::NO_CONTENT, "{attempt}: {body}");
    }
    assert!(state
        .store
        .offline_package_for_user(&package_id, 1)
        .await
        .expect("package lookup")
        .is_none());
    state
        .refresh_store_metrics()
        .await
        .expect("refresh Store-backed metrics snapshot");
    let (_, metrics) = call_text(&app, get("/metrics", None)).await;
    assert!(metrics.contains("plurx_offline_packages{state=\"ready\"} 0"));
    assert!(metrics.contains("plurx_offline_cancellations_total 1"));
    assert!(metrics.contains("plurx_offline_transfer_bytes_total 7"));
}

#[tokio::test]
async fn pgs_overlay_routes_are_default_off() {
    let (app, _) = test_state();
    let admin = setup_admin(&app).await;
    assert_eq!(
        status_of(
            &app,
            get("/api/v1/files/1/subs/0/overlay.json", Some(&admin)),
        )
        .await,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn pgs_overlay_contract_is_authenticated_typed_and_immutable() {
    use plurx_core::domain::{
        ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult, SubtitleStream,
    };
    use sha2::{Digest, Sha256};

    let (app, state) = test_state_with_pgs_overlay().await;
    let admin = setup_admin(&app).await;
    let source_dir = crate::test_temp_path(format!("plurx-pgs-source-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&source_dir).expect("source dir");
    let source = source_dir.join("movie.mkv");
    std::fs::write(&source, b"fixture").expect("source");
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "PGS".into(),
            kind: LibraryKind::Movies,
            paths: vec![source_dir],
            anime: false,
        })
        .await
        .expect("library");
    let movie = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Overlay".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("movie");
    let probe = ProbeResult {
        duration_ms: Some(10_000),
        container: Some("mkv".into()),
        video_codec: Some("hevc".into()),
        subtitle_streams: vec![
            SubtitleStream {
                index: 0,
                codec: "hdmv_pgs_subtitle".into(),
                ..Default::default()
            },
            SubtitleStream {
                index: 1,
                codec: "subrip".into(),
                ..Default::default()
            },
            SubtitleStream {
                index: 2,
                codec: "pgssub".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let file_id = state
        .store
        .upsert_file(movie, &source.to_string_lossy(), 7, 1, &probe)
        .await
        .expect("file");
    let file = state
        .store
        .get_file(file_id)
        .await
        .expect("read file")
        .expect("file exists");

    let generation = crate::pgs_overlay::generation(&file, 0);
    let generation_dir = crate::pgs_overlay::generation_dir(&state.subs_dir, &file, 0);
    let objects_dir = generation_dir.join("objects");
    std::fs::create_dir_all(&objects_dir).expect("objects");
    let png = b"content-addressed-png-fixture";
    let object_hash = hex::encode(Sha256::digest(png));
    std::fs::write(objects_dir.join(format!("{object_hash}.png")), png).expect("object");
    let seeded_manifest = json!({
        "schema": 1,
        "generation": generation,
        "file_id": file_id,
        "track_index": 0,
        "kind": "pgs",
        "timebase": "source_ms",
        "duration_ms": 10000,
        "cues": []
    });
    std::fs::write(
        generation_dir.join("manifest.json"),
        serde_json::to_vec_pretty(&seeded_manifest).expect("manifest json"),
    )
    .expect("manifest");

    let manifest_uri = format!("/api/v1/files/{file_id}/subs/0/overlay.json");
    assert_eq!(
        status_of(&app, get(&manifest_uri, None)).await,
        StatusCode::UNAUTHORIZED
    );
    let response = app
        .clone()
        .oneshot(get(&manifest_uri, Some(&admin)))
        .await
        .expect("manifest response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "private, no-cache");
    assert!(response.headers().get("etag").is_some());

    let object_uri =
        format!("/api/v1/files/{file_id}/subs/0/overlay/{generation}/objects/{object_hash}.png");
    assert_eq!(
        status_of(&app, get(&object_uri, None)).await,
        StatusCode::UNAUTHORIZED
    );
    let response = app
        .clone()
        .oneshot(get(&object_uri, Some(&admin)))
        .await
        .expect("object response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "image/png");
    assert_eq!(
        response.headers()["cache-control"],
        "private, max-age=31536000, immutable"
    );
    assert_eq!(response.headers()["etag"], format!("\"{object_hash}\""));

    assert_eq!(
        status_of(
            &app,
            get(
                &format!("/api/v1/files/{file_id}/subs/0/overlay/wrong/objects/{object_hash}.png"),
                Some(&admin),
            ),
        )
        .await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status_of(
            &app,
            get(
                &format!("/api/v1/files/{file_id}/subs/1/overlay.json"),
                Some(&admin),
            ),
        )
        .await,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );

    // A power-loss-shaped published directory must not become a permanent
    // 500. The next manifest read removes it, owns a fresh preparation,
    // and returns the ordinary retry contract.
    std::fs::write(generation_dir.join("manifest.json"), b"").expect("tear published manifest");
    let (status, body) = call(&app, get(&manifest_uri, Some(&admin))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["state"], "preparing");

    // A second PGS track has no cache. Preparation is detached and the
    // request returns promptly instead of blocking video startup.
    let (status, body) = call(
        &app,
        get(
            &format!("/api/v1/files/{file_id}/subs/2/overlay.json"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["state"], "preparing");
    assert_eq!(body["retry_after_ms"], 1000);
}

struct Seed {
    lib: i64,
    movie: i64,
    file: i64,
    show: i64,
    season: i64,
    ep: i64,
}

struct AudiobookSeed {
    item: i64,
}

async fn seed_audiobook(state: &AppState) -> AudiobookSeed {
    use plurx_core::domain::{
        AudioStream, ItemKind, LibraryKind, MetadataPatch, NewItem, NewLibrary, ProbeResult,
    };

    let dir = crate::test_temp_path(format!("plurx-audiobook-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("audiobook dir");
    let library = state
        .store
        .create_library(&NewLibrary {
            name: format!("Audiobooks {}", uuid::Uuid::new_v4()),
            kind: LibraryKind::Books,
            paths: vec![dir.clone()],
            anime: false,
        })
        .await
        .expect("audiobook library");
    let item = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Audiobook,
            parent_id: None,
            title: "The Contract Audiobook".into(),
            year: Some(2026),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("audiobook item");

    // Insert in deliberately hostile lexical/insertion order. The detail
    // endpoint owns playback order and must return 1, 2, 10.
    for (filename, duration_ms) in [
        ("Part 10.mp3", 300_000),
        ("Part 2.mp3", 120_000),
        ("Part 1.mp3", 60_000),
    ] {
        let path = dir.join(filename);
        std::fs::write(&path, b"audio fixture").expect("audiobook part");
        let chapters = if filename == "Part 1.mp3" {
            Some(
                    r#"{"chapters":[{"id":0,"start_time":"0.000","end_time":"30.000","tags":{"title":"Opening"}}]}"#
                        .to_owned(),
                )
        } else {
            Some(r#"{"chapters":[]}"#.to_owned())
        };
        state
            .store
            .upsert_file(
                item,
                &path.to_string_lossy(),
                13,
                duration_ms,
                &ProbeResult {
                    duration_ms: Some(duration_ms),
                    container: Some("mp3".into()),
                    audio_streams: vec![AudioStream {
                        index: 0,
                        codec: "mp3".into(),
                        channels: Some(2),
                        default: true,
                        ..Default::default()
                    }],
                    raw_json: chapters,
                    ..Default::default()
                },
            )
            .await
            .expect("audiobook file");
    }
    state
        .store
        .apply_metadata(
            item,
            &MetadataPatch {
                runtime_ms: Some(480_000),
                ..Default::default()
            },
        )
        .await
        .expect("audiobook runtime");
    AudiobookSeed { item }
}

async fn seed_content(state: &AppState) -> Seed {
    use plurx_core::domain::{
        AudioStream, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult, SubtitleStream,
    };

    let lib = state
        .store
        .create_library(&NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec![std::path::PathBuf::from("/media")],
            anime: false,
        })
        .await
        .expect("lib");
    let movie = state
        .store
        .insert_item(&NewItem {
            library_id: lib.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Heat".into(),
            year: Some(1995),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("movie");
    // A real (tiny) file on disk so decision/direct/detail treat it as present.
    let dir = crate::test_temp_path(format!("plurx-media-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("mediadir");
    let mpath = dir.join("Heat.mp4");
    // `serve_file_range` refuses bytes whose on-disk length disagrees with
    // the size the catalogue recorded, so the seed has to record what it
    // actually wrote. It recorded 42 for 35 bytes, and every direct-play,
    // range and Plex-part read of this fixture answered 404.
    const PLACEHOLDER: &[u8] = b"\x00\x00\x00\x18ftypmp42 tiny placeholder bytes";
    std::fs::write(&mpath, PLACEHOLDER).expect("write");
    let placeholder_len = PLACEHOLDER.len() as i64;
    let placeholder_mtime = std::fs::metadata(&mpath)
        .expect("fixture metadata")
        .modified()
        .expect("fixture mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("fixture epoch")
        .as_secs() as i64;
    let probe = ProbeResult {
            duration_ms: Some(9_000_000),
            container: Some("mp4".into()),
            video_codec: Some("h264".into()),
            width: Some(1920),
            height: Some(1080),
            bit_depth: Some(8),
            bitrate: Some(8_000_000),
            audio_streams: vec![AudioStream {
                index: 0,
                codec: "aac".into(),
                channels: Some(2),
                language: Some("eng".into()),
                default: true,
                ..Default::default()
            }],
            subtitle_streams: vec![SubtitleStream {
                index: 0,
                codec: "subrip".into(),
                language: Some("eng".into()),
                ..Default::default()
            }],
            raw_json: Some(
                r#"{"chapters":[{"start_time":"0.000","end_time":"90.000","tags":{"title":"Opening"}},{"start_time":"8700.000","end_time":"9000.000","tags":{"title":"End Credits"}}]}"#
                    .to_owned(),
            ),
            ..Default::default()
        };
    let file = state
        .store
        .upsert_file(
            movie,
            &mpath.to_string_lossy(),
            placeholder_len,
            placeholder_mtime,
            &probe,
        )
        .await
        .expect("file");
    let show = state
        .store
        .insert_item(&NewItem {
            library_id: lib.id,
            kind: ItemKind::Show,
            parent_id: None,
            title: "The Wire".into(),
            year: Some(2002),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("show");
    let season = state
        .store
        .insert_item(&NewItem {
            library_id: lib.id,
            kind: ItemKind::Season,
            parent_id: Some(show),
            title: "Season 1".into(),
            year: None,
            season_number: Some(1),
            episode_number: None,
        })
        .await
        .expect("season");
    let ep = state
        .store
        .insert_item(&NewItem {
            library_id: lib.id,
            kind: ItemKind::Episode,
            parent_id: Some(season),
            title: "The Target".into(),
            year: None,
            season_number: Some(1),
            episode_number: Some(1),
        })
        .await
        .expect("ep");
    state
        .store
        .upsert_file(
            ep,
            &mpath.to_string_lossy(),
            placeholder_len,
            placeholder_mtime,
            &probe,
        )
        .await
        .expect("epfile");
    Seed {
        lib: lib.id,
        movie,
        file,
        show,
        season,
        ep,
    }
}

struct HomeSeed {
    lib: i64,
    folder: i64,
    video: i64,
    photo: i64,
    photo_bytes: Vec<u8>,
}

/// A home library on disk: one folder holding a clip and a still.
async fn seed_home(state: &AppState) -> HomeSeed {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};

    let dir = crate::test_temp_path(format!("plurx-home-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("2019")).expect("mediadir");
    let lib = state
        .store
        .create_library(&NewLibrary {
            name: "Home videos".into(),
            kind: LibraryKind::Home,
            paths: vec![dir.clone()],
            anime: false,
        })
        .await
        .expect("lib");
    let new_item = |kind, parent, title: &str| NewItem {
        library_id: lib.id,
        kind,
        parent_id: parent,
        title: title.to_owned(),
        year: None,
        season_number: None,
        episode_number: None,
    };
    let folder = state
        .store
        .insert_item(&new_item(ItemKind::Folder, None, "2019"))
        .await
        .expect("folder");
    let video = state
        .store
        .insert_item(&new_item(ItemKind::Video, Some(folder), "Beach day"))
        .await
        .expect("video");
    let photo = state
        .store
        .insert_item(&new_item(ItemKind::Photo, Some(folder), "IMG_4021"))
        .await
        .expect("photo");

    let vpath = dir.join("2019/Beach day.mp4");
    const HOME_PLACEHOLDER: &[u8] = b"\x00\x00\x00\x18ftypmp42 tiny placeholder";
    std::fs::write(&vpath, HOME_PLACEHOLDER).expect("write video");
    state
        .store
        .upsert_file(
            video,
            &vpath.to_string_lossy(),
            HOME_PLACEHOLDER.len() as i64,
            std::fs::metadata(&vpath)
                .expect("video metadata")
                .modified()
                .expect("video mtime")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("video epoch")
                .as_secs() as i64,
            &ProbeResult {
                duration_ms: Some(12_000),
                container: Some("mp4".into()),
                video_codec: Some("h264".into()),
                width: Some(1920),
                height: Some(1080),
                ..Default::default()
            },
        )
        .await
        .expect("video file");

    let photo_bytes = b"\xff\xd8\xff\xe0 pretend this is a jpeg \xff\xd9".to_vec();
    let ppath = dir.join("2019/IMG_4021.jpg");
    std::fs::write(&ppath, &photo_bytes).expect("write photo");
    state
        .store
        .upsert_file(
            photo,
            &ppath.to_string_lossy(),
            photo_bytes.len() as i64,
            std::fs::metadata(&ppath)
                .expect("photo metadata")
                .modified()
                .expect("photo mtime")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("photo epoch")
                .as_secs() as i64,
            &ProbeResult {
                container: Some("jpg".into()),
                width: Some(4032),
                height: Some(3024),
                ..Default::default()
            },
        )
        .await
        .expect("photo file");

    state
        .store
        .apply_metadata(
            video,
            &plurx_core::domain::MetadataPatch {
                recorded_at: Some("2019-06-14".into()),
                ..Default::default()
            },
        )
        .await
        .expect("video date");
    HomeSeed {
        lib: lib.id,
        folder,
        video,
        photo,
        photo_bytes,
    }
}

#[tokio::test]
async fn photos_serve_as_bytes_with_ranges() {
    let (app, state, _runtime) = test_state_with_runtime().await;
    let token = setup_admin(&app).await;
    let h = seed_home(&state).await;

    // The original: real bytes, right type, and range-capable — a photo
    // never touches the playback pipeline.
    let resp = app
        .clone()
        .oneshot(get(
            &format!("/api/v1/items/{}/photo", h.photo),
            Some(&token),
        ))
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/jpeg")
    );
    assert_eq!(
        resp.headers()
            .get("accept-ranges")
            .and_then(|v| v.to_str().ok()),
        Some("bytes")
    );
    let body = resp.into_body().collect().await.expect("body").to_bytes();
    assert_eq!(body.as_ref(), h.photo_bytes.as_slice());

    // A range request is honored.
    let req = Request::builder()
        .uri(format!("/api/v1/items/{}/photo", h.photo))
        .header("authorization", format!("Bearer {token}"))
        .header("range", "bytes=0-3")
        .body(Body::empty())
        .expect("req");
    let resp = app.clone().oneshot(req).await.expect("resp");
    assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
    let body = resp.into_body().collect().await.expect("body").to_bytes();
    assert_eq!(body.len(), 4);

    // No thumbnail generated yet → the original, not a broken image.
    let resp = app
        .clone()
        .oneshot(get(
            &format!("/api/v1/items/{}/photo?size=thumb", h.photo),
            Some(&token),
        ))
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::OK);

    // Only photos have a photo endpoint.
    let (status, _) = call(
        &app,
        get(&format!("/api/v1/items/{}/photo", h.video), Some(&token)),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &app,
        get(&format!("/api/v1/items/{}/photo", h.folder), Some(&token)),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Unauthenticated is refused, like every other media route.
    let (status, _) = call(&app, get(&format!("/api/v1/items/{}/photo", h.photo), None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn home_items_carry_dates_and_tags_on_the_wire() {
    let (app, state) = test_state();
    let token = setup_admin(&app).await;
    let h = seed_home(&state).await;

    let (status, detail) = call(
        &app,
        get(&format!("/api/v1/items/{}", h.video), Some(&token)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["item"]["kind"], "video");
    assert_eq!(detail["item"]["recorded_at"], "2019-06-14");
    assert_eq!(detail["item"]["tags"], json!([]));
    assert_eq!(detail["ancestors"][0]["title"], "2019", "breadcrumb");
    assert_eq!(
        detail["files"].as_array().map(Vec::len),
        Some(1),
        "a home video has files exactly like a movie does"
    );

    // The folder's detail lists its children, and has no files of its own.
    let (_, folder) = call(
        &app,
        get(&format!("/api/v1/items/{}", h.folder), Some(&token)),
    )
    .await;
    assert_eq!(folder["children"].as_array().map(Vec::len), Some(2));
    assert_eq!(folder["files"].as_array().map(Vec::len), Some(0));

    // Photos stay out of the home screen's recently-added row.
    let (_, hubs) = call(&app, get("/api/v1/hubs", Some(&token))).await;
    let kinds: Vec<&str> = hubs["recently_added"]
        .as_array()
        .expect("array")
        .iter()
        .filter_map(|i| i["kind"].as_str())
        .collect();
    assert!(!kinds.contains(&"photo"), "kinds: {kinds:?}");
    assert!(kinds.contains(&"video"));
    let _ = h.lib;
}

fn patch(uri: &str, token: Option<&str>, body: Value) -> Request<Body> {
    let mut b = Request::builder()
        .method("PATCH")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    b.body(Body::from(body.to_string())).expect("req")
}

#[tokio::test]
async fn editing_home_metadata_sets_clears_and_refuses() {
    let (app, state) = test_state();
    let token = setup_admin(&app).await;
    let h = seed_home(&state).await;
    let s = seed_content(&state).await;

    // Set several fields at once.
    let (status, body) = call(
        &app,
        patch(
            &format!("/api/v1/items/{}", h.video),
            Some(&token),
            json!({
                "title": "  Beach day, take two  ",
                "overview": "Windy.",
                "recorded_at": "2019-06-15",
                "year": 2019,
                "tags": ["beach", " kids ", "Beach", ""]
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["title"], "Beach day, take two", "titles are trimmed");
    assert_eq!(body["recorded_at"], "2019-06-15");
    assert_eq!(body["year"], 2019);
    assert_eq!(
        body["tags"],
        json!(["beach", "kids"]),
        "tags are trimmed and de-duplicated"
    );

    // null clears; an absent field is left alone.
    let (status, body) = call(
        &app,
        patch(
            &format!("/api/v1/items/{}", h.video),
            Some(&token),
            json!({ "recorded_at": null, "overview": null }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["recorded_at"], Value::Null);
    assert_eq!(body["overview"], Value::Null);
    assert_eq!(body["title"], "Beach day, take two");
    assert_eq!(body["tags"], json!(["beach", "kids"]));

    // Clearing tags is an empty array, not null.
    let (_, body) = call(
        &app,
        patch(
            &format!("/api/v1/items/{}", h.video),
            Some(&token),
            json!({ "tags": [] }),
        ),
    )
    .await;
    assert_eq!(body["tags"], json!([]));

    // The edit sticks — a re-read shows it, not just the response.
    let (_, detail) = call(
        &app,
        get(&format!("/api/v1/items/{}", h.video), Some(&token)),
    )
    .await;
    assert_eq!(detail["item"]["title"], "Beach day, take two");

    // Folders are retitlable too (the directory on disk is never renamed).
    let (status, body) = call(
        &app,
        patch(
            &format!("/api/v1/items/{}", h.folder),
            Some(&token),
            json!({ "title": "Summer 2019" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["title"], "Summer 2019");

    // Rejections: empty title, unsortable date, nothing to do.
    for bad in [
        json!({ "title": "   " }),
        json!({ "recorded_at": "last summer" }),
        json!({ "recorded_at": "14/06/2019" }),
        json!({}),
    ] {
        let (status, _) = call(
            &app,
            patch(
                &format!("/api/v1/items/{}", h.video),
                Some(&token),
                bad.clone(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "should reject {bad}");
    }

    // A movie is owned by its metadata agent: refused, with a reason.
    let (status, body) = call(
        &app,
        patch(
            &format!("/api/v1/items/{}", s.movie),
            Some(&token),
            json!({ "title": "Heat (director's cut)" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("home libraries"),
        "error should say why: {body}"
    );

    // Admin only, and a missing item is a 404.
    let (status, _) = call(
        &app,
        patch(
            &format!("/api/v1/items/{}", h.video),
            None,
            json!({ "title": "nope" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(
        &app,
        patch("/api/v1/items/999999", Some(&token), json!({"title": "x"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn home_browse_sorts_by_date_and_resumes() {
    let (app, state) = test_state();
    let token = setup_admin(&app).await;
    let h = seed_home(&state).await;

    // sort=recorded is accepted and puts dated items first.
    let (status, list) = call(
        &app,
        get(
            &format!("/api/v1/libraries/{}/items?sort=recorded", h.lib),
            Some(&token),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["total"], 1, "only the folder sits at the root");

    // A home video carries a resolution badge, exactly like a movie.
    let (_, folder) = call(
        &app,
        get(&format!("/api/v1/items/{}", h.folder), Some(&token)),
    )
    .await;
    let children = folder["children"].as_array().expect("children");
    assert_eq!(children[0]["kind"], "video", "media before photos here");
    assert_eq!(
        children[0]["resolution"],
        Value::Null,
        "detail has no badge"
    );

    // Half-watch the clip: it must show up in continue-watching.
    let (status, _) = call(
        &app,
        post(
            &format!("/api/v1/items/{}/progress", h.video),
            Some(&token),
            json!({ "position_ms": 4_000, "duration_ms": 12_000 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, hubs) = call(&app, get("/api/v1/hubs", Some(&token))).await;
    let resuming: Vec<i64> = hubs["continue_watching"]
        .as_array()
        .expect("array")
        .iter()
        .filter_map(|i| i["id"].as_i64())
        .collect();
    assert!(
        resuming.contains(&h.video),
        "a partially-watched home video belongs in continue-watching: {hubs}"
    );
}

/// The real start route must keep its authoritative presence check even
/// when detail has a newer, bounded observation cache. A poisoned detail
/// probe is counted through the router, not an unused cache instance.
#[tokio::test]
async fn playback_decision_does_not_probe_detail_availability() {
    let (_, mut state) = test_state();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = Arc::clone(&calls);
    state.detail_availability =
        crate::availability::AvailabilityCache::with_test_probe(move |_| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                false
            }
        });
    let app = router(state.clone());
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let (status, body) = call(
        &app,
        get(
            &format!(
                "/api/v1/files/{}/decision?vcodec=h264&acodec=aac&container=mp4&hdr=0",
                seeded.file
            ),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["method"], "direct_play");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

/// A big remux gets told to go through MSE; an ordinary direct play does
/// not. Both halves matter — the second is the regression that would
/// reroute a whole library's worth of files that were working.
#[tokio::test]
async fn a_high_bitrate_remux_is_hinted_toward_segments() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;

    // The seeded file is an 8 Mb/s H.264 MP4: a browser that takes it
    // direct-plays, and there is no transport choice to hint about.
    let (status, body) = call(
        &app,
        get(
            &format!(
                "/api/v1/files/{}/decision?vcodec=h264&acodec=aac&container=mp4&hdr=0",
                s.file
            ),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["method"], "direct_play");
    assert!(body["prefer_segmented"].is_null(), "{body}");
    // The badge field reaches the wire through `Decision`'s flatten, so
    // nothing in plurxd would notice if it stopped. Which *grade* each
    // delivery reports is pinned in playback/mod.rs; what this pins is
    // that the key is there at all, on every method.
    assert_eq!(body["delivered_dynamic_range"], "sdr", "{body}");

    // A 69 Mb/s HEVC MKV with TrueHD: the video decodes, the container and
    // the audio do not, so it remuxes — and it is far too fast for the
    // browser's 2.2 s progressive buffer.
    let dir = crate::test_temp_path(format!("plurx-big-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("mediadir");
    let path = dir.join("Big.mkv");
    std::fs::write(&path, b"\x1a\x45\xdf\xa3 tiny placeholder").expect("write");
    let probe = plurx_core::domain::ProbeResult {
        duration_ms: Some(9_000_000),
        container: Some("mkv".into()),
        video_codec: Some("hevc".into()),
        width: Some(3840),
        height: Some(2160),
        bit_depth: Some(10),
        bitrate: Some(69_000_000),
        audio_streams: vec![plurx_core::domain::AudioStream {
            index: 0,
            codec: "truehd".into(),
            channels: Some(8),
            language: Some("eng".into()),
            default: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    let big = state
        .store
        .upsert_file(s.movie, &path.to_string_lossy(), 99, 1, &probe)
        .await
        .expect("file");

    let (status, body) = call(
        &app,
        get(
            &format!(
                "/api/v1/files/{big}/decision?vcodec=h264,hevc&acodec=aac&container=mp4&hdr=1"
            ),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["method"], "remux", "{body}");
    let why = body["prefer_segmented"].as_str().unwrap_or_default();
    assert!(why.contains("69 Mb/s"), "{body}");
}

/// Exercise the progressive response, including its actual FFmpeg process and
/// fragmented MP4 body. The old lowercase-v map selects the JPEG in cover-first
/// inputs even though the scanner has selected the moving film.
#[tokio::test]
async fn progressive_remux_delivers_first_playable_video_and_selected_audio() {
    use plurx_core::testfixtures::{ffmpeg, require_ffmpeg, run};
    use std::process::Command;

    fn atoms(mut bytes: &[u8]) -> Vec<&[u8]> {
        let mut atoms = Vec::new();
        while !bytes.is_empty() {
            let size =
                u32::from_be_bytes(bytes[..4].try_into().expect("four-byte box size")) as usize;
            assert!(size >= 8);
            let (atom, rest) = bytes.split_at(size);
            atoms.push(atom);
            bytes = rest;
        }
        atoms
    }

    fn decoded_video(path: &Path) -> Vec<u8> {
        run(Command::new(ffmpeg())
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-map", "0:V:0", "-threads", "1", "-f", "rawvideo", "pipe:1"]))
    }

    require_ffmpeg();
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    let dir = crate::test_tempdir().expect("progressive remux fixtures");
    let cover = dir.path().join("cover.jpg");
    run(Command::new(ffmpeg())
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=red:s=32x32",
            "-frames:v",
            "1",
            "-c:v",
            "mjpeg",
            "-threads",
            "1",
        ])
        .arg(&cover));

    for (name, has_cover, playable_streams) in [
        ("ordinary", false, 1),
        ("cover-first", true, 2),
        ("audio-with-cover", true, 0),
    ] {
        let source = dir.path().join(format!("{name}.mp4"));
        let mut fixture = Command::new(ffmpeg());
        fixture.args(["-v", "error", "-i"]).arg(&cover).args([
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=96x64:r=8:d=1",
            "-f",
            "lavfi",
            "-i",
            "color=blue:s=64x48:r=8:d=1",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=44100:d=1",
            "-f",
            "lavfi",
            "-i",
            "sine=f=880:r=48000:d=1",
        ]);
        for input in 1..=playable_streams {
            fixture.args(["-map", &format!("{input}:v")]);
        }
        fixture.args([
            "-map", "3:a", "-map", "4:a", "-c:a", "aac", "-c:v", "libx264", "-pix_fmt", "yuv420p",
            "-threads", "1",
        ]);
        if has_cover {
            fixture.args([
                "-map",
                "0:v",
                &format!("-c:v:{playable_streams}"),
                "copy",
                &format!("-disposition:v:{playable_streams}"),
                "attached_pic",
            ]);
        }
        fixture.arg(&source);
        run(&mut fixture);
        if has_cover {
            // The MOV muxer writes cover art into udta at the end of moov.
            // Move udta before the track atoms so the demuxer sees the cover
            // first. The atoms' sizes and all media chunk offsets stay fixed.
            let original = std::fs::read(&source).expect("read");
            let mut reordered = Vec::new();
            for atom in atoms(&original) {
                if &atom[4..8] == b"moov" {
                    let mut children = atoms(&atom[8..]);
                    children.sort_by_key(|child| &child[4..8] != b"udta");
                    reordered.extend_from_slice(&atom[..8]);
                    reordered.extend(children.into_iter().flatten());
                } else {
                    reordered.extend_from_slice(atom);
                }
            }
            std::fs::write(&source, reordered).expect("write");
        }

        let scan = plurx_core::scan::probe::probe(&source)
            .await
            .expect("scan source");
        if has_cover {
            let raw: Value =
                serde_json::from_str(scan.raw_json.as_deref().expect("raw probe JSON"))
                    .expect("probe JSON");
            assert_eq!(
                raw["streams"][0]["disposition"]["attached_pic"], 1,
                "{name}"
            );
        }
        let dimensions = (playable_streams != 0).then_some((96, 64));
        assert_eq!(scan.width.zip(scan.height), dimensions, "{name}");
        let metadata = std::fs::metadata(&source).expect("metadata");
        let mtime = metadata
            .modified()
            .expect("modified")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("duration since");
        let file_id = state
            .store
            .upsert_file(
                seed.movie,
                source.to_str().expect("UTF-8 fixture path"),
                metadata.len() as i64,
                mtime.as_secs() as i64,
                &scan,
            )
            .await
            .expect("catalogue fixture");

        let response = app.clone().oneshot(get(
            &format!("/api/v1/files/{file_id}/stream.mp4?vcodec=h264&acodec=aac&container=mp4&audio=1"),
            Some(&admin),
        )).await.expect("progressive response");
        assert_eq!(response.status(), StatusCode::OK, "{name}");
        let body = response
            .into_body()
            .collect()
            .await
            .expect("response body")
            .to_bytes();
        let output = dir.path().join(format!("{name}-progressive.mp4"));
        std::fs::write(&output, body).expect("write");
        let delivered = plurx_core::scan::probe::probe(&output)
            .await
            .expect("scan remux output");
        assert_eq!(delivered.width.zip(delivered.height), dimensions, "{name}");
        let raw: Value =
            serde_json::from_str(delivered.raw_json.as_deref().expect("raw probe JSON"))
                .expect("probe JSON");
        assert_eq!(
            raw["streams"].as_array().expect("JSON array").len(),
            1 + usize::from(dimensions.is_some()),
            "{name}"
        );
        assert_eq!(delivered.audio_streams.len(), 1, "{name}");
        assert_eq!(
            delivered.audio_streams[0].sample_rate,
            Some(48_000),
            "{name}"
        );
        if dimensions.is_some() {
            let film = decoded_video(&source);
            let frame_bytes = 96 * 64 * 3 / 2;
            assert_eq!(film.len(), 8 * frame_bytes, "{name}");
            assert!(
                film.chunks_exact(frame_bytes)
                    .any(|frame| frame != &film[..frame_bytes]),
                "{name} has motion"
            );
            assert_eq!(
                decoded_video(&output),
                film,
                "{name} must carry the scanned film"
            );
        }
    }
}

/// A caller-selected audio track must replace the policy default before
/// capability evaluation. This is the retained regression for #265: with
/// the production selection handling removed, the second request silently
/// returns the first request's direct-play verdict.
#[tokio::test]
async fn selected_unsupported_audio_changes_the_delivery_decision() {
    use plurx_core::domain::{AudioStream, ProbeResult};

    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let dir = crate::test_temp_path(format!("plurx-selected-audio-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("media dir");
    let path = dir.join("Two Audio Tracks.mp4");
    std::fs::write(&path, b"\x00\x00\x00\x18ftypmp42 placeholder").expect("media file");
    let file = state
        .store
        .upsert_file(
            seeded.movie,
            &path.to_string_lossy(),
            24,
            1,
            &ProbeResult {
                duration_ms: Some(60_000),
                container: Some("mp4".into()),
                video_codec: Some("h264".into()),
                width: Some(1920),
                height: Some(1080),
                audio_streams: vec![
                    AudioStream {
                        index: 0,
                        codec: "aac".into(),
                        language: Some("eng".into()),
                        default: true,
                        ..Default::default()
                    },
                    AudioStream {
                        index: 1,
                        codec: "dts".into(),
                        language: Some("fre".into()),
                        default: false,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let caps = "vcodec=h264&acodec=aac&container=mp4&hdr=0";

    let (status, default) = call(
        &app,
        get(
            &format!("/api/v1/files/{file}/decision?{caps}"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{default}");
    assert_eq!(default["method"], "direct_play", "{default}");
    assert!(
        default.get("selection").is_none(),
        "the no-selection response keeps its prior JSON shape: {default}"
    );

    let (status, selected) = call(
        &app,
        get(
            &format!("/api/v1/files/{file}/decision?{caps}&audio=1"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{selected}");
    assert_eq!(selected["method"], "remux", "{selected}");
    assert_eq!(selected["delivery"]["mode"], "remux", "{selected}");
    assert_eq!(selected["delivery"]["aac"], true, "{selected}");
    assert_eq!(selected["selection"]["audio_index"], 1, "{selected}");
    assert_eq!(
        selected["delivery"]["url"],
        format!("/api/v1/files/{file}/stream.mp4?audio=1"),
        "the plan must carry the selection it was decided for: {selected}"
    );
    assert_eq!(
        selected["delivery"]["audio"], selected["selection"]["audio_index"],
        "{selected}"
    );
    assert!(
        selected["reasons"]
            .as_array()
            .is_some_and(|reasons| reasons.iter().any(|reason| {
                reason
                    .as_str()
                    .is_some_and(|reason| reason.contains("audio codec dts unsupported"))
            })),
        "{selected}"
    );

    let (status, invalid) = call(
        &app,
        get(
            &format!("/api/v1/files/{file}/decision?{caps}&audio=9"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    assert_eq!(invalid["error"], "unknown audio track", "{invalid}");

    assert_eq!(
        state
            .store
            .get_setting(plurx_core::store::keys::AUDIO_LANG)
            .await
            .expect("audio setting"),
        None,
        "request-local selection must not create or change a setting"
    );
}

/// A verdict a client cannot execute is worse than no verdict: it plays
/// the wrong language and nothing says so. Direct play hands over the raw
/// file, whose audio track the browser picks from the container flags, so
/// selecting any other track has to change the *plan* — and the plan URL
/// has to carry the selection, because a bare `stream.mp4` re-derives the
/// language policy instead. Retained regression for #265 review finding 1.
#[tokio::test]
async fn the_delivery_plan_carries_a_selected_non_default_audio_track() {
    use plurx_core::domain::{AudioStream, ProbeResult};

    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let dir = crate::test_temp_path(format!("plurx-plan-audio-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("media dir");
    let path = dir.join("Dual Language.mp4");
    std::fs::write(&path, b"\x00\x00\x00\x18ftypmp42 placeholder").expect("media file");
    let metadata = std::fs::metadata(&path).expect("media metadata");
    // Both tracks decode on this client and the container is native, so
    // nothing but the selection can move the verdict off direct play.
    let file = state
        .store
        .upsert_file(
            seeded.movie,
            &path.to_string_lossy(),
            metadata.len() as i64,
            metadata
                .modified()
                .expect("mtime")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("unix mtime")
                .as_secs() as i64,
            &ProbeResult {
                duration_ms: Some(60_000),
                container: Some("mp4".into()),
                video_codec: Some("h264".into()),
                width: Some(1920),
                height: Some(1080),
                audio_streams: vec![
                    AudioStream {
                        index: 0,
                        codec: "aac".into(),
                        language: Some("eng".into()),
                        default: true,
                        ..Default::default()
                    },
                    AudioStream {
                        index: 1,
                        codec: "aac".into(),
                        language: Some("fre".into()),
                        default: false,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let caps = "vcodec=h264&acodec=aac&container=mp4&hdr=0";

    // The container default: direct play is genuinely executable, and the
    // plan stays the raw file.
    let (status, container_default) = call(
        &app,
        get(
            &format!("/api/v1/files/{file}/decision?{caps}&audio=0"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{container_default}");
    assert_eq!(
        container_default["method"], "direct_play",
        "{container_default}"
    );
    assert_eq!(
        container_default["delivery"]["url"],
        format!("/api/v1/files/{file}/direct"),
        "{container_default}"
    );

    // The second track: decodable, but unreachable through the raw file.
    let (status, selected) = call(
        &app,
        get(
            &format!("/api/v1/files/{file}/decision?{caps}&audio=1"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{selected}");
    assert_eq!(selected["selection"]["audio_index"], 1, "{selected}");
    assert_ne!(
        selected["method"], "direct_play",
        "direct play cannot map a non-container-default track: {selected}"
    );
    assert_eq!(selected["method"], "remux", "{selected}");
    assert_eq!(selected["delivery"]["mode"], "remux", "{selected}");
    assert_eq!(
        selected["delivery"]["aac"], false,
        "the selected track decodes on this client, so only the mapping changed: {selected}"
    );
    assert!(
        selected["reasons"]
            .as_array()
            .is_some_and(|reasons| reasons.iter().any(|reason| reason
                .as_str()
                .is_some_and(|reason| reason.contains("not the container default")))),
        "the downgrade has to say why: {selected}"
    );

    // The plan is executable: its URL names the selection, and following
    // it reaches the remux endpoint rather than a rejected query.
    let plan_url = selected["delivery"]["url"]
        .as_str()
        .expect("a remux plan has a URL")
        .to_owned();
    assert_eq!(
        plan_url,
        format!("/api/v1/files/{file}/stream.mp4?audio=1"),
        "{selected}"
    );
    assert_eq!(
        selected["delivery"]["audio"], selected["selection"]["audio_index"],
        "the HLS transport takes the selection in its session body: {selected}"
    );
    assert_eq!(selected["play_url"], plan_url, "{selected}");
    assert_eq!(
        status_of(&app, get(&plan_url, Some(&admin))).await,
        StatusCode::OK,
        "the server must serve the plan URL it just handed out"
    );

    assert_eq!(
        state
            .store
            .get_setting(plurx_core::store::keys::AUDIO_LANG)
            .await
            .expect("audio setting"),
        None,
        "request-local selection must not create or change a setting"
    );
}

/// Echoing an explicit audio choice must not make the policy-default
/// subtitle part of delivery. Subtitle burn-in is request-local too: the
/// client has to send `subtitle=` before it can change the verdict.
#[tokio::test]
async fn audio_only_selection_does_not_apply_the_policy_default_subtitle() {
    use plurx_core::domain::{AudioStream, ProbeResult, SubtitleStream};

    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let dir = crate::test_temp_path(format!(
        "plurx-audio-only-policy-subtitle-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).expect("media dir");
    let path = dir.join("Foreign Audio With PGS.mp4");
    std::fs::write(&path, b"\x00\x00\x00\x18ftypmp42 placeholder").expect("media file");
    let file = state
        .store
        .upsert_file(
            seeded.movie,
            &path.to_string_lossy(),
            24,
            1,
            &ProbeResult {
                duration_ms: Some(60_000),
                container: Some("mp4".into()),
                video_codec: Some("h264".into()),
                width: Some(1920),
                height: Some(1080),
                audio_streams: vec![AudioStream {
                    index: 0,
                    codec: "aac".into(),
                    language: Some("fre".into()),
                    default: true,
                    ..Default::default()
                }],
                subtitle_streams: vec![SubtitleStream {
                    index: 0,
                    codec: "hdmv_pgs_subtitle".into(),
                    language: Some("eng".into()),
                    default: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let caps = "vcodec=h264&acodec=aac&container=mp4&hdr=0";

    let (status, default) = call(
        &app,
        get(
            &format!("/api/v1/files/{file}/decision?{caps}"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{default}");
    assert_eq!(default["method"], "direct_play", "{default}");

    let (status, audio_only) = call(
        &app,
        get(
            &format!("/api/v1/files/{file}/decision?{caps}&audio=0"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{audio_only}");
    assert_eq!(audio_only["method"], default["method"], "{audio_only}");
    assert_eq!(audio_only["delivery"], default["delivery"], "{audio_only}");
    assert_eq!(audio_only["reasons"], default["reasons"], "{audio_only}");
    assert_eq!(
        audio_only["transcode_audio"], default["transcode_audio"],
        "{audio_only}"
    );
    assert_eq!(audio_only["selection"]["audio_index"], 0, "{audio_only}");
    assert_eq!(
        audio_only["selection"]["subtitle_index"],
        serde_json::Value::Null,
        "an explicit audio-only request does not implicitly select a subtitle: {audio_only}"
    );
    assert_eq!(
        audio_only["selection"]["subtitle_requires_burn_in"], false,
        "{audio_only}"
    );
}

/// `/decision` must say what to DO, not just what was decided. Clients
/// that re-derived policy from `method` got it differently wrong on every
/// platform — Android played transcode verdicts through the copy-only
/// progressive path, Apple re-encoded remux verdicts at a hardcoded
/// 1080p — so the response now carries an executable plan per verdict.
#[tokio::test]
async fn the_decision_carries_an_executable_delivery_plan() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;

    // Direct play: the plan is the file itself.
    let (status, body) = call(
        &app,
        get(
            &format!(
                "/api/v1/files/{}/decision?vcodec=h264&acodec=aac&container=mp4&hdr=0",
                s.file
            ),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["delivery"]["mode"], "direct", "{body}");
    assert_eq!(body["delivery"]["url"], body["play_url"], "{body}");

    // Remux (HEVC decodes, MKV + TrueHD don't): the plan offers both
    // envelopes for the same copied bytes — the progressive URL, and the
    // copy-session POST for players that need HLS transport — and settles
    // the audio question so no client re-derives it.
    let dir = crate::test_temp_path(format!("plurx-plan-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("mediadir");
    let path = dir.join("Plan.mkv");
    std::fs::write(&path, b"\x1a\x45\xdf\xa3 tiny placeholder").expect("write");
    let probe = plurx_core::domain::ProbeResult {
        duration_ms: Some(9_000_000),
        container: Some("mkv".into()),
        video_codec: Some("hevc".into()),
        width: Some(3840),
        height: Some(2160),
        bit_depth: Some(10),
        bitrate: Some(69_000_000),
        audio_streams: vec![plurx_core::domain::AudioStream {
            index: 0,
            codec: "truehd".into(),
            channels: Some(8),
            language: Some("eng".into()),
            default: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    let mkv = state
        .store
        .upsert_file(s.movie, &path.to_string_lossy(), 98, 1, &probe)
        .await
        .expect("file");
    let (status, body) = call(
        &app,
        get(
            &format!(
                "/api/v1/files/{mkv}/decision?vcodec=h264,hevc&acodec=aac&container=mp4&hdr=1"
            ),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["method"], "remux", "{body}");
    assert_eq!(body["delivery"]["mode"], "remux", "{body}");
    assert_eq!(
        body["delivery"]["url"],
        format!("/api/v1/files/{mkv}/stream.mp4"),
        "{body}"
    );
    assert_eq!(
        body["delivery"]["sessions_url"],
        format!("/api/v1/files/{mkv}/hls/sessions"),
        "{body}"
    );
    assert_eq!(
        body["delivery"]["aac"], true,
        "TrueHD is not in the client's acodec list, so the copy session must re-encode it: {body}"
    );
    assert_eq!(body["delivered_dynamic_range"], "sdr", "{body}");

    // Transcode: the plan is a session create, and deliberately carries no
    // height — Auto belongs to the server (the rung depends on which
    // encoder wins, which only the create response knows).
    let (status, body) = call(
            &app,
            get(
                &format!(
                    "/api/v1/files/{}/decision?vcodec=h264&acodec=aac&container=mp4&hdr=0&force=transcode",
                    s.file
                ),
                Some(&admin),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["method"], "transcode", "{body}");
    assert_eq!(body["delivery"]["mode"], "transcode", "{body}");
    assert_eq!(
        body["delivery"]["sessions_url"],
        format!("/api/v1/files/{}/hls/sessions", s.file),
        "{body}"
    );
    assert!(
        body["delivery"].get("height").is_none(),
        "Auto is the server's call, not a field in the plan: {body}"
    );
    assert_eq!(body["delivered_dynamic_range"], "sdr", "{body}");
}

/// Avatar on a Pixel 11 (no Dolby Vision decoder) came back as a progressive
/// remux of its HDR10 base: HDR10-E is applied only on an HLS session, so
/// the Developer setting had no effect there. With the setting on, a DV
/// source a non-DV client would receive as HDR10 comes over HLS; with it off
/// the decision is unchanged.
#[tokio::test]
async fn processed_hdr10_setting_routes_a_non_dv_client_over_hls() {
    use plurx_core::domain::{AudioStream, DolbyVisionFacts, ProbeResult};

    crate::transcode::require_ffmpeg();
    let system = crate::state::SystemInfo {
        dovi_rpu: true,
        dolby_vision_convert: true,
        ..Default::default()
    };
    let (app, state) = test_state_with_system(system);
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let seed = |profile: i64, container: &str, audio: &str| ProbeResult {
        duration_ms: Some(12_000),
        container: Some(container.into()),
        video_codec: Some("hevc".into()),
        video_profile: Some("Main 10".into()),
        width: Some(640),
        height: Some(360),
        bit_depth: Some(10),
        hdr: Some("dolby_vision".into()),
        hdr_format: Some(format!(
            "Dolby Vision · Profile {profile} (HDR10-compatible)"
        )),
        dolby_vision: DolbyVisionFacts {
            profile: Some(profile),
            level: Some(6),
            bl_compat_id: Some(1),
            el_present: Some(profile == 7),
            rpu_present: Some(true),
        },
        bitrate: Some(2_000_000),
        audio_streams: vec![AudioStream {
            index: 0,
            codec: audio.into(),
            channels: Some(2),
            language: Some("eng".into()),
            default: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut files = Vec::new();
    for (kind, probe) in [
        ("closed-gop", seed(7, "mkv", "truehd")),
        ("open-gop", seed(8, "mp4", "aac")),
    ] {
        let source = plurx_core::testfixtures::source(kind);
        let metadata = std::fs::metadata(&source).expect("DV fixture metadata");
        files.push(
            state
                .store
                .upsert_file(
                    seeded.movie,
                    &source.to_string_lossy(),
                    metadata.len() as i64,
                    1,
                    &probe,
                )
                .await
                .expect("seed DV source"),
        );
    }
    let caps = |transports: Value| {
        json!({
            "v": 2,
            "client": {"kind": "android", "build": "175"},
            "video": [{
                "codec": "hevc",
                "profiles": ["main10"],
                "max_height": 2160,
                "present": ["sdr", "pq"],
                "dv_profiles": []
            }],
            "audio": ["aac"],
            "containers": ["mp4", "mkv"],
            "transports": transports,
            "display": {"hdr": true, "dolby_vision": false}
        })
    };
    let decide = |file: i64, transports: Value| {
        let app = app.clone();
        let caps = caps(transports);
        let admin = admin.clone();
        async move {
            let (status, body) = call(
                &app,
                post(
                    &format!("/api/v1/files/{file}/decision"),
                    Some(&admin),
                    json!({"caps": caps}),
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body
        }
    };
    let both = || json!(["progressive", "hls"]);
    // Setting off: the ordinary progressive delivery of the HDR10 base.
    for file in &files {
        let body = decide(*file, both()).await;
        assert_eq!(body["delivered_dynamic_range"], "hdr10", "{body}");
        assert_ne!(body["method"], "transcode", "{body}");
        assert!(body["delivery"].get("requires_hls").is_none(), "{body}");
    }

    let (status, saved) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({"dolby_vision_hdr_processing": true}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    for file in &files {
        let body = decide(*file, both()).await;
        assert_eq!(body["method"], "remux", "{body}");
        assert_eq!(body["delivery"]["requires_hls"], true, "{body}");
        assert_eq!(body["delivered_dynamic_range"], "hdr10", "{body}");
        assert!(
            body["reasons"]
                .as_array()
                .expect("reasons")
                .iter()
                .any(|reason| reason.as_str().is_some_and(|text| text.contains("HDR10"))),
            "{body}"
        );
        // A client that cannot take HLS keeps its ordinary delivery.
        let progressive = decide(*file, json!(["progressive"])).await;
        assert!(
            progressive["delivery"].get("requires_hls").is_none(),
            "{progressive}"
        );
    }
}

#[tokio::test]
async fn android_dv_delivery_http_boundaries_bind_conversion_to_hls_and_narrow_progressive() {
    use plurx_core::domain::{AudioStream, DolbyVisionFacts, ProbeResult};

    crate::transcode::require_ffmpeg();
    let system = crate::state::SystemInfo {
        dovi_rpu: true,
        dolby_vision_convert: true,
        ..Default::default()
    };
    let (app, state) = test_state_with_system(system);
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let source = plurx_core::testfixtures::source("closed-gop");
    let metadata = std::fs::metadata(&source).expect("DV boundary fixture metadata");
    let file = state
        .store
        .upsert_file(
            seeded.movie,
            &source.to_string_lossy(),
            metadata.len() as i64,
            metadata
                .modified()
                .expect("mtime")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("unix mtime")
                .as_secs() as i64,
            &ProbeResult {
                duration_ms: Some(12_000),
                container: Some("mkv".into()),
                video_codec: Some("hevc".into()),
                video_profile: Some("Main 10".into()),
                width: Some(640),
                height: Some(360),
                bit_depth: Some(10),
                hdr: Some("dolby_vision".into()),
                hdr_format: Some("Dolby Vision · Profile 7 (HDR10-compatible)".into()),
                dolby_vision: DolbyVisionFacts {
                    profile: Some(7),
                    level: Some(6),
                    bl_compat_id: Some(1),
                    el_present: Some(true),
                    rpu_present: Some(true),
                },
                bitrate: Some(2_000_000),
                audio_streams: vec![AudioStream {
                    index: 0,
                    codec: "aac".into(),
                    channels: Some(2),
                    language: Some("eng".into()),
                    default: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .await
        .expect("seed Profile 7 source");

    let caps = |transports: Value| {
        json!({
            "v": 2,
            "client": {"kind": "android", "build": "109"},
            "video": [{
                "codec": "hevc",
                "profiles": ["main10"],
                "max_height": 2160,
                "present": ["sdr", "pq"],
                "dv_profiles": [5, 8]
            }],
            "audio": ["aac"],
            "containers": ["mp4"],
            "transports": transports,
            "dv_transport": "hls",
            "display": {"hdr": true, "dolby_vision": true}
        })
    };
    let decision_path = format!("/api/v1/files/{file}/decision");

    let (status, hls) = call(
        &app,
        post(
            &decision_path,
            Some(&admin),
            json!({"caps": caps(json!(["progressive", "hls"]))}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{hls}");
    assert_eq!(hls["method"], "remux", "{hls}");
    assert_eq!(hls["convert_dolby_vision"], true, "{hls}");
    assert_eq!(hls["delivery"]["requires_hls"], true, "{hls}");
    assert_eq!(hls["delivered_dolby_vision_profile"], 8, "{hls}");

    // A progressive HEVC copy keeps its in-band parameter sets, so it needs
    // no header proof and no Developer override: the DV narrowing
    // contract below holds on the default settings.

    for transports in [json!(["progressive"]), json!([])] {
        let (status, narrowed) = call(
            &app,
            post(
                &decision_path,
                Some(&admin),
                json!({"caps": caps(transports)}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{narrowed}");
        assert_eq!(narrowed["method"], "remux", "{narrowed}");
        assert_eq!(narrowed["convert_dolby_vision"], false, "{narrowed}");
        assert_eq!(narrowed["preserve_dolby_vision"], false, "{narrowed}");
        assert_eq!(narrowed["delivered_dynamic_range"], "hdr10", "{narrowed}");
        assert!(
            narrowed["delivery"].get("requires_hls").is_none(),
            "{narrowed}"
        );
    }

    let legacy_path = format!(
        "{decision_path}?vcodec=hevc&acodec=aac&container=mp4&hdr=1&hdr10t=1&dvprofile=5,8&dvhls=1"
    );
    let (status, legacy) = call(&app, get(&legacy_path, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{legacy}");
    assert_eq!(legacy["convert_dolby_vision"], true, "{legacy}");
    assert_eq!(legacy["delivery"]["requires_hls"], true, "{legacy}");

    let progressive_path = format!(
            "/api/v1/files/{file}/stream.mp4?start=1&audio=0&audio_offset_ms=250&vcodec=hevc&acodec=aac&container=mp4&hdr=1&hdr10t=1&dvprofile=5,8&dvhls=1"
        );
    let progressive = app
        .clone()
        .oneshot(get(&progressive_path, Some(&admin)))
        .await
        .expect("progressive response");
    assert_eq!(
        progressive.status(),
        StatusCode::OK,
        "a stale conversion URL must narrow to the compatible base"
    );
    assert!(progressive
        .headers()
        .get("x-plurx-media-origin-ms")
        .is_some());
    drop(progressive);

    state
        .store
        .put_setting(plurx_core::store::keys::DV_CONVERT, "0")
        .await
        .expect("disable conversion explicitly");
    let (status, disabled) = call(
        &app,
        post(
            &decision_path,
            Some(&admin),
            json!({"caps": caps(json!(["progressive", "hls"]))}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{disabled}");
    assert_eq!(disabled["convert_dolby_vision"], false, "{disabled}");
    assert_eq!(disabled["delivered_dynamic_range"], "hdr10", "{disabled}");
}

/// ADAPTIVE-QUALITY advertises the source-filtered ladder, and immutable
/// encoded VOD normalizes a stray height to the closest supported rung
/// while preserving an explicit source-height request. Live recovery is
/// pinned off so it cannot hide an encoded-path regression.
#[tokio::test]
async fn the_ladder_is_advertised_and_stray_heights_snap() {
    crate::transcode::require_ffmpeg();
    let (app, state, runtime) = test_state_with_runtime().await;
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;
    // Encoded VOD must satisfy both requests without the retained engine.
    state
        .store
        .put_setting(plurx_core::store::keys::VOD_LIVE_RECOVERY, "0")
        .await
        .expect("pin the refusal policy this test is about");

    // A 900p source: not itself a rung, which is the interesting case.
    let dir = crate::test_temp_path(format!("plurx-ladder-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("Odd.mkv");
    write_real_av_fixture(&path, 8);
    let metadata = std::fs::metadata(&path).expect("fixture metadata");
    let mtime = metadata
        .modified()
        .expect("fixture mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("fixture after Unix epoch")
        .as_secs() as i64;
    let held = std::fs::File::open(&path).expect("held fixture source");
    let raw_json = crate::ffmpeg::held_source_probe_json(
        &held,
        crate::process_control::ChildWork::background("test fixture probe"),
    )
    .await
    .expect("exact fixture probe");
    let probe = plurx_core::domain::ProbeResult {
        duration_ms: Some(8_000),
        container: Some("mkv".into()),
        video_codec: Some("h264".into()),
        width: Some(1600),
        height: Some(900),
        audio_streams: vec![plurx_core::domain::AudioStream {
            index: 0,
            codec: "aac".into(),
            channels: Some(2),
            default: true,
            ..Default::default()
        }],
        raw_json: Some(raw_json),
        ..Default::default()
    };
    let odd = state
        .store
        .upsert_file(
            s.movie,
            &path.to_string_lossy(),
            i64::try_from(metadata.len()).expect("fixture size"),
            mtime,
            &probe,
        )
        .await
        .expect("file");
    store_current_fragment_index(&state, odd).await;

    // The decision advertises the ladder, filtered to the source: a 900p
    // file offers 720 and below, priced both ways.
    let (status, body) = call(
        &app,
        get(
            &format!("/api/v1/files/{odd}/decision?vcodec=h264&acodec=aac&container=mp4&hdr=0"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let heights: Vec<i64> = body["ladder"]
        .as_array()
        .expect("ladder")
        .iter()
        .map(|r| r["height"].as_i64().expect("height"))
        .collect();
    assert_eq!(
        heights,
        vec![720, 480, 360, 240, 144],
        "source-filtered, top first: {body}"
    );
    assert_eq!(body["ladder"][0]["total_kbps"], 4_160, "{body}");
    assert_eq!(body["ladder"][0]["peak_kbps"], 6_160, "{body}");

    let runtime = runtime
        .as_ref()
        .map(crate::test_runtime::RealRuntime::handle);
    let cpu_in_use = || {
        runtime.as_ref().map(|runtime| {
            runtime
                .accounting()
                .map(|accounting| accounting.used.cpu_ns_per_second)
                .ok()
        })
    };
    let idle_cpu = cpu_in_use();
    for (playback_id, height, expected_height) in [("pb-snap", 850, 720), ("pb-promise", 900, 900)]
    {
        let (status, body) = call(
            &app,
            post(
                &format!("/api/v1/files/{odd}/hls/sessions"),
                Some(&admin),
                json!({ "playback_id": playback_id, "height": height }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["vod"], true, "{body}");
        assert_eq!(body["height"], expected_height, "{body}");
        // An encoded rendition outlives an ordinary session end as a dormant
        // owner of its admitted work. The operator stop retires it, as the
        // Activity page does, so the next start is not refused for it.
        let session = body["session_id"].as_str().expect("session id");
        let (status, body) = call(
            &app,
            delete(
                &format!("/api/v1/activity/sessions/{session}"),
                Some(&admin),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        tokio::time::timeout(Duration::from_secs(30), async {
            while cpu_in_use() != idle_cpu {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the stopped encode returns its CPU claim");
    }
}

/// The write path and the read paths have to agree on the primary key.
/// They did not: `/client-log` classified from the player's own `ua` field
/// and wrote under `chrome`, while `/decision` and session-create had no
/// hint and fell through to a header test that matched `AppleWebKit` and
/// read under `apple`. Every browser prior was maintained and never read.
/// So this test refuses to touch the store directly — it reports telemetry
/// and reads the prior back over the wire, with one unmodified shipping
/// User-Agent on every request, which is the only shape that can catch it.
#[tokio::test]
async fn a_browser_reads_back_the_prior_it_reported_over_the_wire() {
    use super::test_agents::{CHROME_WINDOWS_UA, FIREFOX_WINDOWS_UA};

    crate::transcode::require_ffmpeg();
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;
    prepare_vod_copy_fixture(&state, s.file, 16).await;

    let as_client = |mut request: Request<Body>, ua: &'static str| {
        request.headers_mut().insert(
            "x-forwarded-for",
            axum::http::HeaderValue::from_static("203.0.113.91"),
        );
        request.headers_mut().insert(
            axum::http::header::USER_AGENT,
            axum::http::HeaderValue::from_static(ua),
        );
        request
    };
    let decision_url = format!(
        "/api/v1/files/{}/decision?vcodec=h264&acodec=aac&container=mp4&hdr=0",
        s.file
    );

    // The web player reports over `/client-log`, exactly as it ships:
    // no `client` query parameter anywhere, and the `ua` field carrying
    // its own short label rather than the header.
    let (status, _) = call(
        &app,
        as_client(
            post(
                "/api/v1/client-log",
                Some(&admin),
                json!({
                    "event": "ttff",
                    "bandwidth": 9_000,
                    "height": 1080,
                    "ua": "Chrome"
                }),
            ),
            CHROME_WINDOWS_UA,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Recording is asynchronous, so poll the wire rather than the store.
    let mut decision = json!({});
    for _ in 0..3_000 {
        let (status, body) = call(
            &app,
            as_client(get(&decision_url, Some(&admin)), CHROME_WINDOWS_UA),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        if body.get("prior_kbps").is_some() {
            decision = body;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        decision
            .get("prior_kbps")
            .and_then(serde_json::Value::as_u64),
        Some(9_000),
        "the browser must read back the prior it just reported: {decision}"
    );

    let (status, session) = call(
        &app,
        as_client(
            post(
                &format!("/api/v1/files/{}/hls/sessions", s.file),
                Some(&admin),
                json!({ "playback_id": "browser-prior-roundtrip", "copy": true }),
            ),
            CHROME_WINDOWS_UA,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{session}");
    assert_eq!(
        session
            .get("prior_kbps")
            .and_then(serde_json::Value::as_u64),
        Some(9_000),
        "session-create must resolve the same key as /decision: {session}"
    );
    if let Some(session_id) = session["session_id"].as_str() {
        state.transcode.stop_session(session_id, "test").await;
    }

    // The class is still part of the key: a different browser on the same
    // /24 starts cold rather than inheriting somebody else's link history.
    let (status, other) = call(
        &app,
        as_client(get(&decision_url, Some(&admin)), FIREFOX_WINDOWS_UA),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{other}");
    assert!(
        other.get("prior_kbps").is_none(),
        "a different client class must not read the Chrome prior: {other}"
    );
}

#[tokio::test]
async fn network_prior_is_opt_in_and_additive_on_decision_and_session_wires() {
    use plurx_core::domain::NetworkPriorObservation;

    crate::transcode::require_ffmpeg();
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;
    prepare_vod_copy_fixture(&state, s.file, 16).await;
    let request_with_network = |mut request: Request<Body>, ua: &'static str| {
        request.headers_mut().insert(
            "x-forwarded-for",
            axum::http::HeaderValue::from_static("192.0.2.143"),
        );
        request.headers_mut().insert(
            axum::http::header::USER_AGENT,
            axum::http::HeaderValue::from_static(ua),
        );
        request
    };
    let decision_url = format!(
        "/api/v1/files/{}/decision?vcodec=h264&acodec=aac&container=mp4&hdr=0&client=apple",
        s.file
    );

    let (status, cold) = call(
        &app,
        request_with_network(get(&decision_url, Some(&admin)), "Apple AVPlayer"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cold}");
    assert!(
        cold.get("prior_kbps").is_none(),
        "a network with no stored prior gets a byte-for-byte additive response: {cold}"
    );
    let (status, cold_session) = call(
        &app,
        request_with_network(
            post(
                &format!("/api/v1/files/{}/hls/sessions", s.file),
                Some(&admin),
                json!({ "playback_id": "network-prior-cold-wire", "copy": true }),
            ),
            "Apple AVPlayer",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cold_session}");
    assert!(
        cold_session.get("prior_kbps").is_none(),
        "a network with no stored prior omits the additive key: {cold_session}"
    );
    if let Some(session_id) = cold_session["session_id"].as_str() {
        state.transcode.stop_session(session_id, "test").await;
    }

    let (status, settings) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "playback_network_priors": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["playback_network_priors"], true);
    let user = state
        .store
        .get_user_by_username("paul")
        .await
        .expect("admin lookup")
        .expect("admin user");
    let credential_generation = plurx_core::domain::CredentialGeneration::derive(
        user.id,
        user.created_at,
        &user.password_hash,
    );
    state
        .store
        .observe_network_prior(&NetworkPriorObservation {
            credential_generation: credential_generation.clone(),
            client_class: "apple".to_owned(),
            network_fingerprint: "192.0.2.0/24".to_owned(),
            throughput_kbps: Some(20_000),
            observed_at_ms: 1_700_000_000_000,
            ..NetworkPriorObservation::default()
        })
        .await
        .expect("seed prior");

    let (status, warm) = call(
        &app,
        request_with_network(get(&decision_url, Some(&admin)), "Apple AVPlayer"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{warm}");
    assert_eq!(warm["prior_kbps"], 20_000, "{warm}");

    let (status, session) = call(
        &app,
        request_with_network(
            post(
                &format!("/api/v1/files/{}/hls/sessions", s.file),
                Some(&admin),
                json!({ "playback_id": "network-prior-wire", "copy": true }),
            ),
            "Apple AVPlayer",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{session}");
    assert_eq!(session["prior_kbps"], 20_000, "{session}");
    if let Some(session_id) = session["session_id"].as_str() {
        state.transcode.stop_session(session_id, "test").await;
    }
}

/// The `resolution` sort's order is reproducible from the rows it returns.
///
/// A native client merging several libraries' cursors compares rows on
/// `(resolution ?? -1) DESC, sort_title ASC, id ASC` — the key the row
/// carries, not the one the SQL computed. A root photo in a Home library
/// is probed and has a real file height but no `resolution` on its DTO, so
/// the server has to rank it where an absent `resolution` puts it; ranked
/// by its 3024-px height it would lead a cursor the client reads as
/// unsorted, and the merge would have to drain every other cursor to
/// place it.
#[tokio::test]
async fn library_resolution_sort_is_ordered_by_the_resolution_each_row_carries() {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};

    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let lib = state
        .store
        .create_library(&NewLibrary {
            name: "Home".into(),
            kind: LibraryKind::Home,
            paths: vec![std::path::PathBuf::from("/home-media")],
            anime: false,
        })
        .await
        .expect("lib");
    let mut ids = std::collections::HashMap::new();
    for (title, kind, height) in [
        ("Pier at Dusk", ItemKind::Photo, Some(3024)),
        ("Beach Day", ItemKind::Video, Some(720)),
        ("Birthday", ItemKind::Video, Some(2160)),
        ("Zebra Crossing", ItemKind::Video, None),
    ] {
        let id = state
            .store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind,
                parent_id: None,
                title: title.into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        if let Some(height) = height {
            state
                .store
                .upsert_file(
                    id,
                    &format!("/home-media/{title}"),
                    1_000,
                    1,
                    &ProbeResult {
                        height: Some(height),
                        ..Default::default()
                    },
                )
                .await
                .expect("file");
        }
        ids.insert(title, id);
    }

    let (status, body) = call(
        &app,
        get(
            &format!("/api/v1/libraries/{}/items?sort=resolution", lib.id),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body["items"].as_array().expect("items");
    let photo = rows
        .iter()
        .find(|row| row["id"] == ids["Pier at Dusk"])
        .expect("the photo is on the page");
    assert!(
        photo.get("resolution").is_none_or(Value::is_null),
        "a photo carries no resolution: {photo}"
    );

    // The client's comparator, applied to what the client received.
    let key = |row: &Value| {
        (
            std::cmp::Reverse(row["resolution"].as_i64().unwrap_or(-1)),
            row["sort_title"].as_str().expect("sort_title").to_owned(),
            row["id"].as_i64().expect("id"),
        )
    };
    let returned: Vec<_> = rows.iter().map(key).collect();
    let mut reordered = returned.clone();
    reordered.sort();
    assert_eq!(
        returned, reordered,
        "the server's order is not the order of the keys it sent"
    );
    assert_eq!(
        rows.iter()
            .map(|row| row["id"].as_i64().expect("id"))
            .collect::<Vec<_>>(),
        vec![
            ids["Birthday"],
            ids["Beach Day"],
            ids["Pier at Dusk"],
            ids["Zebra Crossing"],
        ]
    );
}

#[tokio::test]
async fn seeded_read_surface() {
    let (app, state, _runtime) = test_state_with_runtime().await;
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;

    let authed: Vec<String> = vec![
        "/api/v1/hubs".into(),
        "/api/v1/search?q=Heat".into(),
        format!("/api/v1/items/{}", s.movie),
        format!("/api/v1/items/{}", s.show),
        format!("/api/v1/items/{}", s.season),
        format!("/api/v1/items/{}", s.ep),
        format!("/api/v1/libraries/{}/items", s.lib),
        format!(
            "/api/v1/libraries/{}/items?sort=title&limit=5&offset=0",
            s.lib
        ),
        format!("/api/v1/libraries/{}/items?sort=added", s.lib),
        format!("/api/v1/libraries/{}/items?sort=year", s.lib),
        format!("/api/v1/libraries/{}/items?sort=resolution", s.lib),
        format!(
            "/api/v1/files/{}/decision?vcodec=h264,hevc&acodec=aac&container=mp4&hdr=0",
            s.file
        ),
        format!(
            "/api/v1/files/{}/decision?vcodec=vp9&acodec=opus&container=webm&hdr=0&force=transcode",
            s.file
        ),
        "/api/v1/system".into(),
        "/api/v1/system/logs?level=trace&limit=10".into(),
        "/api/v1/scan/status".into(),
        "/api/v1/settings".into(),
        "/api/v1/users".into(),
        "/api/v1/trakt/status".into(),
    ];
    for uri in &authed {
        let status = call(&app, get(uri, Some(&admin))).await.0;
        assert!(status.is_success(), "GET {uri} -> {status}");
    }

    // Public / static, no token.
    for uri in [
        "/",
        "/manifest.webmanifest",
        "/icons/icon-192.png",
        "/icons/apple-touch-icon.png",
        "/assets/hls.min.js",
        "/assets/cluster-panel.js",
        "/assets/playback-policy.js",
        "/assets/playback-control.js",
        "/assets/live-tv.js",
        "/assets/reader.js",
        "/assets/reader.css",
        "/healthz",
        "/readyz",
        "/metrics",
        "/api/v1/server",
    ] {
        let status = app
            .clone()
            .oneshot(get(uri, None))
            .await
            .expect("r")
            .status();
        assert!(status.is_success(), "GET {uri} -> {status}");
    }
    // Every split-shell asset, from the table rather than by hand, so a new
    // file cannot be added to the shell and left unroutable.
    for (path, _, _) in crate::http::web::WEB_ASSETS {
        let uri = format!("/assets/{path}?v=deadbeefdeadbeef");
        let status = app
            .clone()
            .oneshot(get(&uri, None))
            .await
            .expect("r")
            .status();
        assert!(status.is_success(), "GET {uri} -> {status}");
    }
    // …and an asset that is not in the table is a 404, not the shell.
    let status = app
        .clone()
        .oneshot(get("/assets/nope.js", None))
        .await
        .expect("r")
        .status();
    assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
    // Unknown icon → 404.
    let status = app
        .clone()
        .oneshot(get("/icons/nope.png", None))
        .await
        .expect("r")
        .status();
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Direct play the real file (whole, then a range).
    let status = app
        .clone()
        .oneshot(get(
            &format!("/api/v1/files/{}/direct", s.file),
            Some(&admin),
        ))
        .await
        .expect("r")
        .status();
    assert!(
        status == StatusCode::OK || status == StatusCode::PARTIAL_CONTENT,
        "direct -> {status}"
    );
    let ranged = Request::builder()
        .uri(format!("/api/v1/files/{}/direct?token={admin}", s.file))
        .header("range", "bytes=0-3")
        .body(Body::empty())
        .expect("req");
    let status = app.clone().oneshot(ranged).await.expect("r").status();
    assert_eq!(status, StatusCode::PARTIAL_CONTENT, "ranged -> {status}");
}

#[tokio::test]
async fn speaker_atmos_ranges_are_authorized_and_bound_to_source_generation() {
    use plurx_core::domain::{AudioStream, ProbeResult};
    use sha2::{Digest, Sha256};

    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    let directory = tempfile::tempdir().expect("fixture directory");
    let source = directory.path().join("source.mkv");
    tokio::fs::write(&source, b"original source")
        .await
        .expect("write source");
    let metadata = tokio::fs::metadata(&source).await.expect("source metadata");
    let modified = metadata
        .modified()
        .expect("source mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("positive mtime")
        .as_secs() as i64;
    let id = state
        .store
        .upsert_file(
            seed.movie,
            &source.to_string_lossy(),
            metadata.len() as i64,
            modified,
            &ProbeResult {
                audio_streams: vec![
                    AudioStream {
                        codec: "truehd".into(),
                        ..Default::default()
                    },
                    AudioStream {
                        codec: "aac".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        )
        .await
        .expect("source file");
    let file = state
        .store
        .get_file(id)
        .await
        .expect("read source")
        .expect("file");
    let key = format!(
        "{:x}",
        Sha256::digest(
            crate::fragment_index_cluster::inspect_source(&file)
                .await
                .expect("source generation")
                .as_bytes()
        )
    );
    let asset = state
        .runtime_cache_dir
        .join("speaker-atmos-v1")
        .join(id.to_string())
        .join("0")
        .join(format!("{key}.wav"));
    let discovery = format!("/api/v1/files/{id}/speaker-atmos/0");
    assert_eq!(
        status_of(&app, get(&discovery, Some(&admin))).await,
        StatusCode::NOT_FOUND
    );
    tokio::fs::create_dir_all(asset.parent().expect("asset parent"))
        .await
        .expect("asset directory");
    tokio::fs::write(&asset, b"RIFF012345")
        .await
        .expect("derived data fixture");
    assert_eq!(
        status_of(&app, get(&discovery, None)).await,
        StatusCode::UNAUTHORIZED
    );
    let (status, discovered) = call(&app, get(&discovery, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(discovered["version"], key);
    let served = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("{discovery}/{key}"))
                .header("authorization", format!("Bearer {admin}"))
                .header("range", "bytes=4-6")
                .body(Body::empty())
                .expect("range request"),
        )
        .await
        .expect("range response");
    let (response, body) = served.into_parts();
    assert_eq!(response.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.headers["content-type"], "audio/wav");
    assert_eq!(response.headers["content-range"], "bytes 4-6/10");
    assert_eq!(
        axum::body::to_bytes(body, 10).await.expect("body").as_ref(),
        b"012"
    );
    assert_eq!(
        status_of(&app, get(&format!("{discovery}/other"), Some(&admin))).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status_of(
            &app,
            get(&format!("/api/v1/files/{id}/speaker-atmos/1"), Some(&admin)),
        )
        .await,
        StatusCode::NOT_FOUND
    );
    tokio::fs::write(&source, b"changed media with another length")
        .await
        .expect("replace source bytes");
    assert_eq!(
        status_of(&app, get(&format!("{discovery}/{key}"), Some(&admin))).await,
        StatusCode::NOT_FOUND
    );
}

/// The HLS sidecar serves only its own session's pinned source, selected
/// soundtrack and achieved origin: the WAVE is rebased so the session's first
/// sample is the body's first sample, and every other binding is a 404.
#[tokio::test]
async fn hls_speaker_atmos_is_bound_to_the_session_pin_track_and_origin() {
    use plurx_core::domain::{AudioStream, ProbeResult};
    use sha2::{Digest, Sha256};

    let (app, state) = test_state();
    let seed = seed_content(&state).await;
    let directory = tempfile::tempdir().expect("fixture directory");
    let source = directory.path().join("source.mkv");
    tokio::fs::write(&source, b"original source")
        .await
        .expect("write source");
    let metadata = tokio::fs::metadata(&source).await.expect("source metadata");
    let modified = metadata
        .modified()
        .expect("source mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("positive mtime")
        .as_secs() as i64;
    let id = state
        .store
        .upsert_file(
            seed.movie,
            &source.to_string_lossy(),
            metadata.len() as i64,
            modified,
            &ProbeResult {
                audio_streams: vec![
                    AudioStream {
                        index: 0,
                        codec: "truehd".into(),
                        ..Default::default()
                    },
                    AudioStream {
                        index: 1,
                        codec: "aac".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        )
        .await
        .expect("source file");
    let file = state
        .store
        .get_file(id)
        .await
        .expect("read source")
        .expect("file");
    let pin = crate::fragment_index_cluster::inspect_source(&file)
        .await
        .expect("source generation");
    let key = super::playback_handoffs::speaker_atmos_source_key(&pin);
    let version_at = |samples: u64| {
        format!(
            "{:x}",
            Sha256::digest(format!("{key}:{samples}").as_bytes())
        )
    };

    // A 100-frame float render: RIFF, fmt (16), data.
    let samples: Vec<u8> = (0..800u32).map(|byte| (byte % 251) as u8).collect();
    let mut wave = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
    wave.extend_from_slice(&16u32.to_le_bytes());
    for field in [3u16, 2] {
        wave.extend_from_slice(&field.to_le_bytes());
    }
    wave.extend_from_slice(&48_000u32.to_le_bytes());
    wave.extend_from_slice(&384_000u32.to_le_bytes());
    for field in [8u16, 32] {
        wave.extend_from_slice(&field.to_le_bytes());
    }
    wave.extend_from_slice(b"data");
    wave.extend_from_slice(&800u32.to_le_bytes());
    wave.extend_from_slice(&samples);
    let asset = state
        .runtime_cache_dir
        .join("speaker-atmos-v1")
        .join(id.to_string())
        .join("0")
        .join(format!("{key}.wav"));
    tokio::fs::create_dir_all(asset.parent().expect("asset parent"))
        .await
        .expect("asset directory");
    tokio::fs::write(&asset, &wave)
        .await
        .expect("render fixture");

    // Origin 10 frames in; the unpinned, foreign-pin and other-track
    // sessions are otherwise identical.
    let origin = 10.0 / 48_000.0;
    let sessions = [
        ("pinned", Some(0), true, Some(pin.as_str())),
        ("unpinned", Some(0), true, None),
        ("replaced", Some(0), true, Some("another-source-generation")),
        ("other-track", Some(1), true, Some(pin.as_str())),
        // A retained attach records no soundtrack: unknown is not track 0.
        ("unknown-track", None, true, Some(pin.as_str())),
        // A copy whose keyframe probe fell back to the requested start.
        ("guessed-origin", Some(0), false, Some(pin.as_str())),
    ];
    let mut ids = std::collections::HashMap::new();
    for (name, audio, exact, session_pin) in sessions {
        let session = uuid::Uuid::new_v4().to_string();
        state
            .transcode
            .install_speaker_atmos_test_session(
                &session,
                id,
                audio,
                (origin, exact),
                session_pin,
                directory.path().join(name),
            )
            .await;
        ids.insert(name, session);
    }
    let discovery =
        |name: &str, track: u32| format!("/api/v1/hls/{}/speaker-atmos/{track}", ids[name]);
    let send = |uri: String, method: &str, range: Option<&str>| {
        let mut request = Request::builder().method(method).uri(uri);
        if let Some(range) = range {
            request = request.header("range", range);
        }
        app.clone()
            .oneshot(request.body(Body::empty()).expect("request"))
    };

    // The session id is the credential; the version binds source and origin.
    let (status, discovered) = call(&app, get(&discovery("pinned", 0), None)).await;
    assert_eq!(status, StatusCode::OK);
    let version = version_at(10);
    assert_eq!(discovered["version"], version);
    assert_ne!(version, version_at(0), "the origin is part of the version");
    for (name, track) in [
        ("pinned", 1),
        ("unpinned", 0),
        ("replaced", 0),
        ("other-track", 0),
        ("other-track", 1),
        ("unknown-track", 0),
        ("guessed-origin", 0),
    ] {
        assert_eq!(
            status_of(&app, get(&discovery(name, track), None)).await,
            StatusCode::NOT_FOUND,
            "{name} track {track}"
        );
    }
    // Owner-only: a session this node does not serve (another node's, or
    // none) is a plain 404 for discovery, GET and HEAD, never a relay.
    let foreign = format!("/api/v1/hls/{}/speaker-atmos/0", uuid::Uuid::new_v4());
    for (uri, method) in [
        (foreign.clone(), "GET"),
        (format!("{foreign}/{}", version_at(10)), "GET"),
        (format!("{foreign}/{}", version_at(10)), "HEAD"),
    ] {
        let response = send(uri.clone(), method, None).await.expect("foreign");
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} {uri}");
    }
    // A malformed version never reaches the session lookup.
    assert_eq!(
        status_of(
            &app,
            get(
                &format!("{}/{}", discovery("pinned", 0), "A".repeat(64)),
                None
            )
        )
        .await,
        StatusCode::NOT_FOUND
    );

    // The whole representation: a 44-byte header, then frame 10 onward.
    let media = format!("{}/{version}", discovery("pinned", 0));
    let total = 44 + 90 * 8;
    let (response, body) = send(media.clone(), "GET", None)
        .await
        .expect("full")
        .into_parts();
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.headers["accept-ranges"], "bytes");
    assert_eq!(response.headers["content-length"], total.to_string());
    let body = axum::body::to_bytes(body, 4_096).await.expect("full body");
    assert_eq!(&body[0..4], b"RIFF");
    assert_eq!(&body[20..22], &3u16.to_le_bytes());
    assert_eq!(&body[40..44], &(90u32 * 8).to_le_bytes());
    assert_eq!(&body[44..], &samples[80..]);

    let (response, body) = send(media.clone(), "HEAD", None)
        .await
        .expect("head")
        .into_parts();
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.headers["content-length"], total.to_string());
    assert!(axum::body::to_bytes(body, 64)
        .await
        .expect("head body")
        .is_empty());

    // A range across the synthesized header and the render.
    let (response, body) = send(media.clone(), "GET", Some("bytes=40-51"))
        .await
        .expect("ranged")
        .into_parts();
    assert_eq!(response.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        response.headers["content-range"],
        format!("bytes 40-51/{total}")
    );
    let body = axum::body::to_bytes(body, 64).await.expect("ranged body");
    assert_eq!(&body[0..4], &(90u32 * 8).to_le_bytes());
    assert_eq!(&body[4..], &samples[80..88]);

    let range = format!("bytes={total}-");
    let response = send(media.clone(), "GET", Some(&range))
        .await
        .expect("unsatisfiable");
    assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);

    // A version minted for another origin is stale.
    assert_eq!(
        status_of(
            &app,
            get(
                &format!("{}/{}", discovery("pinned", 0), version_at(0)),
                None
            )
        )
        .await,
        StatusCode::NOT_FOUND
    );

    // A replaced source invalidates the pinned session's render.
    tokio::fs::write(&source, b"changed media with another length")
        .await
        .expect("replace source bytes");
    assert_eq!(
        status_of(&app, get(&media, None)).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status_of(&app, get(&discovery("pinned", 0), None)).await,
        StatusCode::NOT_FOUND
    );
}

/// A recipe written before the speaker pin existed still deserializes, and an
/// unpinned request writes no field, so old and new recipes are byte-identical.
#[test]
fn session_request_without_a_speaker_pin_round_trips_old_recipes() {
    let mut request: crate::transcode::SessionRequest = serde_json::from_value(serde_json::json!({
        "file_id": 7,
        "playback_id": "player",
        "automatic": true,
        "kind": {"kind": "transcode", "height": 720},
        "start_seconds": 0.0,
        "audio_offset_ms": 0,
        "hdr10": false,
        "presentation": "vod",
    }))
    .expect("an old recipe");
    assert_eq!(request.speaker_atmos_source, None);
    let unpinned = serde_json::to_value(&request).expect("unpinned");
    assert!(unpinned.get("speaker_atmos_source").is_none());
    request.speaker_atmos_source = Some("dev:ino:gen".into());
    let pinned = serde_json::to_value(&request).expect("pinned");
    let back: crate::transcode::SessionRequest =
        serde_json::from_value(pinned).expect("pinned round trip");
    assert_eq!(back.speaker_atmos_source.as_deref(), Some("dev:ino:gen"));
}

#[tokio::test]
async fn season_detail_children_include_batched_resolution_and_hdr_facts() {
    use plurx_core::domain::{AudioStream, ItemKind, NewItem, ProbeResult};

    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let path = crate::test_temp_path(format!("plurx-season-facts-{}.mkv", uuid::Uuid::new_v4()));
    state
        .store
        .upsert_file(
            seeded.ep,
            &path.to_string_lossy(),
            80_000_000_000,
            2,
            &ProbeResult {
                container: Some("mkv".into()),
                video_codec: Some("hevc".into()),
                width: Some(3840),
                height: Some(2160),
                bit_depth: Some(10),
                hdr: Some("dolby_vision".into()),
                hdr_format: Some("Dolby Vision · Profile 7 (HDR10-compatible)".into()),
                bitrate: Some(48_000_000),
                audio_streams: vec![AudioStream {
                    index: 0,
                    codec: "truehd".into(),
                    channels: Some(8),
                    sample_rate: None,
                    language: Some("eng".into()),
                    default: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .await
        .expect("4K episode file");

    let second_episode = state
        .store
        .insert_item(&NewItem {
            library_id: seeded.lib,
            kind: ItemKind::Episode,
            parent_id: Some(seeded.season),
            title: "The Detail".into(),
            year: None,
            season_number: Some(1),
            episode_number: Some(2),
        })
        .await
        .expect("second episode");
    let second_path = crate::test_temp_path(format!(
        "plurx-season-facts-second-{}.mp4",
        uuid::Uuid::new_v4()
    ));
    state
        .store
        .upsert_file(
            second_episode,
            &second_path.to_string_lossy(),
            7_000_000_000,
            1,
            &ProbeResult {
                container: Some("mp4".into()),
                video_codec: Some("h264".into()),
                width: Some(1280),
                height: Some(720),
                bit_depth: Some(8),
                hdr: Some("hdr10".into()),
                hdr_format: Some("HDR10".into()),
                bitrate: Some(5_000_000),
                audio_streams: vec![AudioStream {
                    index: 0,
                    codec: "aac".into(),
                    channels: Some(2),
                    sample_rate: None,
                    language: Some("eng".into()),
                    default: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .await
        .expect("720p episode file");

    let (status, season) = call(
        &app,
        get(&format!("/api/v1/items/{}", seeded.season), Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{season}");
    let episodes = season["children"].as_array().expect("season episodes");
    assert_eq!(episodes.len(), 2, "{season}");
    let episode = &episodes[0];
    assert_eq!(episode["id"], seeded.ep);
    assert_eq!(episode["resolution"], 2160);
    assert_eq!(
        episode["media"],
        json!({
            "files": 2,
            "bytes": 80_000_000_035_i64,
            "video": "HEVC",
            "height": 2160,
            "hdr": "dolby_vision",
            "hdr_format": "Dolby Vision · Profile 7 (HDR10-compatible)",
            "audio": "TrueHD 7.1",
            "container": "MKV"
        })
    );
    let second = &episodes[1];
    assert_eq!(second["id"], second_episode);
    assert_eq!(second["resolution"], 720);
    assert_eq!(
        second["media"],
        json!({
            "files": 1,
            "bytes": 7_000_000_000_i64,
            "video": "H.264",
            "height": 720,
            "hdr": "hdr10",
            "hdr_format": "HDR10",
            "audio": "AAC 2.0",
            "container": "MP4"
        })
    );
}

/// ffprobe reports a container's language tag verbatim, and muxers write
/// `JPN` as readily as `jpn`. Every surface that answers "which audio
/// track" must therefore fold case identically, or the server advertises a
/// default on the detail screen that playback then declines to use. The
/// shared predicate exists precisely so these cannot drift apart; this
/// test is what fails when a caller reintroduces its own inline match.
#[tokio::test]
async fn an_uppercase_language_tag_selects_the_same_audio_on_every_surface() {
    use plurx_core::domain::{AudioStream, ProbeResult, SubtitleStream};

    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let dir = crate::test_temp_path(format!("plurx-uppercase-lang-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("media dir");
    let path = dir.join("Shouty Tags.mp4");
    std::fs::write(&path, b"\x00\x00\x00\x18ftypmp42 placeholder").expect("media file");
    let file = state
        .store
        .upsert_file(
            seeded.movie,
            &path.to_string_lossy(),
            31,
            1,
            &ProbeResult {
                duration_ms: Some(60_000),
                container: Some("mp4".into()),
                video_codec: Some("h264".into()),
                width: Some(1920),
                height: Some(1080),
                audio_streams: vec![
                    AudioStream {
                        index: 0,
                        codec: "aac".into(),
                        channels: Some(2),
                        language: Some("eng".into()),
                        default: true,
                        ..Default::default()
                    },
                    AudioStream {
                        index: 1,
                        codec: "aac".into(),
                        channels: Some(2),
                        // Upper case on purpose: this is the whole test.
                        language: Some("JPN".into()),
                        ..Default::default()
                    },
                ],
                subtitle_streams: vec![SubtitleStream {
                    index: 0,
                    codec: "subrip".into(),
                    language: Some("eng".into()),
                    ..Default::default()
                }],
                // Marks the row probed, which the offline path requires
                // before it will quote anything.
                raw_json: Some("{}".into()),
                ..Default::default()
            },
        )
        .await
        .expect("uppercase-tag file");

    // The shared original-audio rule fires on `JPN`, so every surface must
    // land on the Japanese track paired with the English subtitle — never
    // on the container-default English audio with subtitles off.
    let (status, detail) = call(
        &app,
        get(&format!("/api/v1/items/{}", seeded.movie), Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let shouty = detail["files"]
        .as_array()
        .expect("detail files")
        .iter()
        .find(|f| f["filename"] == "Shouty Tags.mp4")
        .unwrap_or_else(|| panic!("missing uppercase-tag file: {detail}"));
    assert_eq!(
        shouty["playback_defaults"]["audio"]["selected_index"], 1,
        "{shouty}"
    );
    assert_eq!(
        shouty["playback_defaults"]["subtitle"]["selected_index"], 0,
        "{shouty}"
    );

    let (status, decision) = call(
        &app,
        get(
            &format!("/api/v1/files/{file}/decision?vcodec=h264&acodec=aac&container=mp4&hdr=0"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{decision}");
    // An unselected `/decision` keeps its historical shape and marks the
    // policy default on the track itself rather than emitting `selection`.
    let marked_default = |tracks: &str| -> Value {
        decision[tracks]
            .as_array()
            .unwrap_or_else(|| panic!("{tracks} array: {decision}"))
            .iter()
            .find(|track| track["default"] == true)
            .map(|track| track["index"].clone())
            .unwrap_or(Value::Null)
    };
    assert_eq!(
        marked_default("audio"),
        shouty["playback_defaults"]["audio"]["selected_index"],
        "/decision disagreed with the detail screen about an uppercase tag: {decision}"
    );
    assert_eq!(
        marked_default("subtitles"),
        shouty["playback_defaults"]["subtitle"]["selected_index"],
        "{decision}"
    );

    let (status, offline) = call(
        &app,
        get(
            &format!("/api/v1/files/{file}/offline-options"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{offline}");
    assert_eq!(
        offline["recommended_audio_index"], shouty["playback_defaults"]["audio"]["selected_index"],
        "the offline recommendation disagreed with the advertised default: {offline}"
    );
    assert_eq!(
        offline["recommended_subtitle_index"],
        shouty["playback_defaults"]["subtitle"]["selected_index"],
        "{offline}"
    );

    // The fourth surface, and the only one that actually plays the file.
    // The other three merely describe it, so a session that disagreed with
    // them would advertise Japanese and then deliver English — the failure
    // this whole test exists to catch. Compared against the advertised
    // default rather than a literal `1`, so a later change to the policy
    // moves all four together or fails here.
    let session_audio = state
        .transcode
        .session_audio_index(
            &state
                .store
                .get_file(file)
                .await
                .expect("file lookup")
                .expect("uppercase-tag file row"),
        )
        .await;
    assert_eq!(
        serde_json::json!(session_audio),
        shouty["playback_defaults"]["audio"]["selected_index"],
        "a live session disagreed with the advertised default about an \
             uppercase tag: session chose {session_audio:?}"
    );
}

#[tokio::test]
async fn item_detail_reports_policy_defaults_and_language_match_states() {
    use plurx_core::domain::{AudioStream, ProbeResult, SubtitleStream};

    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let dir = crate::test_temp_path(format!("plurx-detail-tracks-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("media dir");

    let french_path = dir.join("French Subtitles.mp4");
    std::fs::write(&french_path, b"present").expect("French media");
    state
        .store
        .upsert_file(
            seeded.ep,
            &french_path.to_string_lossy(),
            7,
            1,
            &ProbeResult {
                container: Some("mp4".into()),
                video_codec: Some("h264".into()),
                audio_streams: vec![AudioStream {
                    index: 0,
                    codec: "aac".into(),
                    language: Some("eng".into()),
                    default: true,
                    ..Default::default()
                }],
                subtitle_streams: vec![SubtitleStream {
                    index: 0,
                    codec: "subrip".into(),
                    language: Some("fre".into()),
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .await
        .expect("French subtitle file");

    // Deliberately absent on disk: stored track facts still have a useful
    // answer, and rendering detail must not become a playback decision.
    let no_subs_path = dir.join("Missing No Subtitles.mp4");
    state
        .store
        .upsert_file(
            seeded.ep,
            &no_subs_path.to_string_lossy(),
            8,
            1,
            &ProbeResult {
                container: Some("mp4".into()),
                video_codec: Some("h264".into()),
                audio_streams: vec![AudioStream {
                    index: 0,
                    codec: "aac".into(),
                    language: Some("eng".into()),
                    default: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .await
        .expect("subtitle-free file");

    let anime_path = dir.join("Dual Audio.mp4");
    std::fs::write(&anime_path, b"present").expect("dual-audio media");
    state
        .store
        .upsert_file(
            seeded.ep,
            &anime_path.to_string_lossy(),
            9,
            1,
            &ProbeResult {
                container: Some("mp4".into()),
                video_codec: Some("h264".into()),
                audio_streams: vec![
                    AudioStream {
                        index: 0,
                        codec: "aac".into(),
                        language: Some("eng".into()),
                        default: true,
                        ..Default::default()
                    },
                    AudioStream {
                        index: 1,
                        codec: "aac".into(),
                        language: Some("jpn".into()),
                        ..Default::default()
                    },
                ],
                subtitle_streams: vec![SubtitleStream {
                    index: 0,
                    codec: "subrip".into(),
                    language: Some("eng".into()),
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .await
        .expect("dual-audio file");

    let untagged_path = dir.join("Untagged Tracks.mp4");
    std::fs::write(&untagged_path, b"present").expect("untagged media");
    state
        .store
        .upsert_file(
            seeded.ep,
            &untagged_path.to_string_lossy(),
            10,
            1,
            &ProbeResult {
                container: Some("mp4".into()),
                video_codec: Some("h264".into()),
                audio_streams: vec![AudioStream {
                    index: 0,
                    codec: "aac".into(),
                    language: None,
                    default: true,
                    ..Default::default()
                }],
                subtitle_streams: vec![SubtitleStream {
                    index: 0,
                    codec: "subrip".into(),
                    language: None,
                    default: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .await
        .expect("untagged file");

    use tracing_subscriber::prelude::*;
    let subscriber =
        tracing_subscriber::registry().with(crate::logbuf::BufferLayer(Arc::clone(&state.logs)));
    let _log_guard = tracing::subscriber::set_default(subscriber);
    let (status, detail) = call(
        &app,
        get(&format!("/api/v1/items/{}", seeded.ep), Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let files = detail["files"].as_array().expect("detail files");
    let named = |filename: &str| {
        files
            .iter()
            .find(|file| file["filename"] == filename)
            .unwrap_or_else(|| panic!("missing {filename}: {detail}"))
    };

    let ordinary = named("Heat.mp4");
    assert_eq!(ordinary["playback_defaults"]["audio"]["selected_index"], 0);
    assert_eq!(
        ordinary["playback_defaults"]["audio"]["preferred_language_status"],
        "selected"
    );
    assert_eq!(
        ordinary["playback_defaults"]["subtitle"]["selected_index"],
        Value::Null
    );
    assert_eq!(
        ordinary["playback_defaults"]["subtitle"]["preferred_language_status"], "available",
        "English subtitles exist but Auto leaves them off over English audio: {ordinary}"
    );

    let french = named("French Subtitles.mp4");
    assert_eq!(
        french["playback_defaults"]["subtitle"]["preferred_language"],
        "eng"
    );
    assert_eq!(
        french["playback_defaults"]["subtitle"]["preferred_language_status"], "missing",
        "{french}"
    );

    let none = named("Missing No Subtitles.mp4");
    assert_eq!(none["available"], false, "{none}");
    assert_eq!(
        none["playback_defaults"]["subtitle"]["preferred_language_status"], "no_tracks",
        "{none}"
    );

    let anime = named("Dual Audio.mp4");
    assert_eq!(anime["playback_defaults"]["audio"]["selected_index"], 1);
    assert_eq!(
        anime["playback_defaults"]["audio"]["preferred_language_status"], "available",
        "English is present, but the shared original-audio rule selects Japanese: {anime}"
    );
    assert_eq!(
        anime["playback_defaults"]["subtitle"]["selected_index"], 0,
        "{anime}"
    );
    assert_eq!(
        anime["playback_defaults"]["subtitle"]["preferred_language_status"], "selected",
        "{anime}"
    );

    let untagged = named("Untagged Tracks.mp4");
    assert_eq!(
        untagged["playback_defaults"]["audio"]["preferred_language_status"], "unknown",
        "an absent language tag is not evidence that English audio is missing: {untagged}"
    );
    assert_eq!(
        untagged["playback_defaults"]["subtitle"]["preferred_language_status"], "unknown",
        "an absent language tag is not evidence that English subtitles are missing: {untagged}"
    );
    assert_eq!(
        state.transcode.active_sessions().await,
        0,
        "browsing detail must not create playback work"
    );
    assert!(
        state
            .logs
            .tail("trace", usize::MAX)
            .iter()
            .all(|entry| !entry.message.contains("playback capability decision")),
        "browsing detail must not emit a playback decision log"
    );
}

#[tokio::test]
async fn shared_native_api_fixture_uses_the_servers_live_wire_keys() {
    const FIXTURE: &str = include_str!("../../../../tests/contracts/native-api.json");

    fn assert_pointers(contract: &Value, live: &Value, pointers: &[&str]) {
        for pointer in pointers {
            let expected = contract
                .pointer(pointer)
                .unwrap_or_else(|| panic!("contract fixture has no {pointer}"));
            let actual = live
                .pointer(pointer)
                .unwrap_or_else(|| panic!("live response has no {pointer}: {live}"));
            if !actual.is_null() {
                assert_eq!(
                    std::mem::discriminant(expected),
                    std::mem::discriminant(actual),
                    "wire type changed at {pointer}: fixture={expected}, live={actual}"
                );
            }
        }
    }

    let contract: Value = serde_json::from_str(FIXTURE).expect("native API fixture JSON");
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let audiobook = seed_audiobook(&state).await;
    let (_, server) = call(&app, get("/api/v1/server", None)).await;
    assert_pointers(
        &contract["server"],
        &server,
        &[
            "/setup_required",
            "/name",
            "/version",
            "/build",
            "/instance_id",
        ],
    );

    let (_, detail) = call(
        &app,
        get(&format!("/api/v1/items/{}", seeded.ep), Some(&admin)),
    )
    .await;
    assert_pointers(
        &contract["item_detail"],
        &detail,
        &[
            "/item/id",
            "/item/library_id",
            "/item/kind",
            "/item/title",
            "/item/added_at",
            "/item/updated_at",
            "/item/tags",
            "/item/genres",
            "/files/0/id",
            "/files/0/filename",
            "/files/0/video_codec",
            "/files/0/audio_streams",
            "/files/0/subtitle_streams",
            "/files/0/playback_defaults/audio/selected_index",
            "/files/0/playback_defaults/audio/preferred_language",
            "/files/0/playback_defaults/audio/preferred_language_status",
            "/files/0/playback_defaults/subtitle/selected_index",
            "/files/0/playback_defaults/subtitle/preferred_language",
            "/files/0/playback_defaults/subtitle/preferred_language_status",
            "/files/0/available",
            "/files/0/probed",
            "/children",
            "/ancestors",
            "/reading",
        ],
    );

    let (_, audiobook_detail) = call(
        &app,
        get(&format!("/api/v1/items/{}", audiobook.item), Some(&admin)),
    )
    .await;
    assert_pointers(
        &contract["audiobook_detail"],
        &audiobook_detail,
        &[
            "/item/kind",
            "/item/runtime_ms",
            "/files/0/chapters/0/index",
            "/files/0/chapters/0/title",
            "/files/0/chapters/0/start_ms",
            "/files/0/chapters/0/end_ms",
            "/files/1/part_offset_ms",
        ],
    );
    assert_eq!(
        audiobook_detail["files"]
            .as_array()
            .expect("audiobook files")
            .iter()
            .map(|file| file["filename"].as_str().expect("filename"))
            .collect::<Vec<_>>(),
        ["Part 1.mp3", "Part 2.mp3", "Part 10.mp3"]
    );
    assert!(
        audiobook_detail["files"][0].get("part_offset_ms").is_none(),
        "the zero offset keeps its backwards-compatible omitted shape"
    );
    assert_eq!(audiobook_detail["files"][1]["part_offset_ms"], 60_000);
    assert_eq!(audiobook_detail["files"][2]["part_offset_ms"], 180_000);

    let (_, page) = call(
        &app,
        get(
            &format!("/api/v1/libraries/{}/items", seeded.lib),
            Some(&admin),
        ),
    )
    .await;
    assert_pointers(
        &contract["page"],
        &page,
        &["/items", "/total", "/offset", "/limit"],
    );

    let (_, decision) = call(
        &app,
        get(
            &format!(
                "/api/v1/files/{}/decision?vcodec=h264,hevc&acodec=aac&container=mp4&hdr=1",
                seeded.file
            ),
            Some(&admin),
        ),
    )
    .await;
    assert_pointers(
        &contract["decision"],
        &decision,
        &[
            "/file_id",
            "/method",
            "/play_url",
            "/delivery/mode",
            "/source/container",
            "/reasons",
            "/audio",
            "/subtitles",
            "/markers",
            "/ladder",
            "/audio_offset_ms",
            "/delivered_dynamic_range",
        ],
    );
}

fn write_chapter_fixture(path: &Path, with_intro: bool) {
    use plurx_core::testfixtures::{ffmpeg, require_ffmpeg, run};
    require_ffmpeg();
    let mut command = std::process::Command::new(ffmpeg());
    command.args([
        "-v",
        "error",
        "-y",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=s=96x64:r=8:d=1",
    ]);
    if with_intro {
        let chapters = path.with_extension("ffmetadata");
        std::fs::write(
            &chapters,
            ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=60000\ntitle=Intro\n",
        )
        .expect("write chapter metadata fixture");
        command
            .args(["-f", "ffmetadata", "-i"])
            .arg(chapters)
            .args(["-map_chapters", "1"]);
    }
    run(command
        .args(["-map", "0:v", "-c:v", "libx264", "-threads", "1"])
        .arg(path));
}

async fn catalogue_legacy_chapter_fixture(
    state: &AppState,
    item_id: i64,
    path: &Path,
) -> plurx_core::domain::MediaFile {
    let metadata = std::fs::metadata(path).expect("metadata");
    let mtime = metadata
        .modified()
        .expect("modified")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("duration since");
    let file_id = state
        .store
        .upsert_file(
            item_id,
            path.to_str().expect("UTF-8 fixture path"),
            metadata.len() as i64,
            mtime.as_secs() as i64,
            &plurx_core::domain::ProbeResult {
                duration_ms: Some(9_000_000),
                container: Some("mp4".into()),
                video_codec: Some("h264".into()),
                width: Some(96),
                height: Some(64),
                raw_json: Some(r#"{"format":{"duration":"9000"},"streams":[]}"#.into()),
                ..Default::default()
            },
        )
        .await
        .expect("upsert fixture file");
    state
        .store
        .get_file(file_id)
        .await
        .expect("get file")
        .expect("fixture file exists")
}

fn chapter_decision(file_id: i64, token: &str) -> Request<Body> {
    get(
        &format!("/api/v1/files/{file_id}/decision?vcodec=h264&acodec=aac&container=mp4"),
        Some(token),
    )
}

async fn wait_for_chapter_probe(
    state: &AppState,
    pause: &tokio::sync::Barrier,
    worker: &mut tokio::task::JoinHandle<()>,
) {
    let failure = tokio::select! {
        _ = pause.wait() => return,
        result = worker => format!("chapter worker exited before reaching the probe: {result:?}"),
        // This watchdog includes queue admission and opening the source. The
        // probe fixture still sets its own deadline once the worker arrives.
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            "timed out waiting for the background chapter probe".to_owned()
        },
    };
    panic!(
        "{failure}: {:?}",
        state
            .store
            .analysis_requests(10)
            .await
            .expect("analysis requests")
    );
}

async fn configure_chapter_worker(state: &AppState) {
    use plurx_core::store::keys;
    state
        .store
        .put_setting(keys::ANALYSIS_LEASE_SECS, "15")
        .await
        .expect("put setting");
}

async fn wait_out_chapter_attempt(state: &AppState, request_id: &str, retry_at_ms: i64) {
    // A failed or superseded claim can keep its source reservation for its lease.
    let expires = state
        .store
        .analysis_attempts(request_id, 1)
        .await
        .expect("analysis attempts")[0]
        .claim_expires_at_ms;
    let wait = expires
        .max(retry_at_ms)
        .saturating_sub(crate::state::clock_ms())
        .max(0);
    tokio::time::sleep(Duration::from_millis(wait as u64 + 1)).await;
}

#[tokio::test]
async fn playback_chapter_timeout_is_unknown_and_retry_preserves_manual_edits() {
    let (app, state) = test_state();
    configure_chapter_worker(&state).await;
    let admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    let dir = crate::test_tempdir().expect("test tempdir");
    let path = dir.path().join("legacy.mp4");
    write_chapter_fixture(&path, true);
    let file = catalogue_legacy_chapter_fixture(&state, seed.movie, &path).await;

    let pause = stream::pause_next_chapter_probe_for_test(&file.path, Some(Duration::from_secs(1)));
    let ((status, first), (other_status, second)) =
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            tokio::join!(
                call(&app, chapter_decision(file.id, &admin)),
                call(&app, chapter_decision(file.id, &admin)),
            )
        })
        .await
        .expect("Play must never await the chapter probe");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(other_status, StatusCode::OK);
    assert_eq!(first["markers"], json!([]));
    assert_eq!(second["markers"], json!([]));
    assert!(
        state
            .store
            .analysis_requests(10)
            .await
            .expect("analysis requests")
            .is_empty(),
        "Play returned while the background owner was unavailable to admit work"
    );
    let mut worker = tokio::spawn(
        state
            .jobs
            .clone()
            .work_cluster_fragment_index_queue(state.transcode.clone()),
    );
    wait_for_chapter_probe(&state, &pause, &mut worker).await;
    let queue = state
        .store
        .analysis_requests(10)
        .await
        .expect("analysis requests");
    assert_eq!(queue.len(), 1, "one durable request for both decisions");
    assert_eq!(queue[0].trigger, "background");
    let request_id = &queue[0].request_id;
    worker.await.expect("chapter worker task");

    let retry = state
        .store
        .analysis_request(request_id)
        .await
        .expect("analysis request")
        .expect("retry request exists");
    assert_eq!(retry.state, "queued");
    assert_eq!(retry.last_error_code, "source_probe_timeout");
    let identity = stream::annotation_source_identity(&file);
    assert!(state
        .store
        .timeline_annotation_set(file.id, &identity)
        .await
        .expect("timeline annotation set")
        .is_none());

    wait_out_chapter_attempt(&state, request_id, retry.not_before_ms).await;
    let pause = stream::pause_next_chapter_probe_for_test(&file.path, None);
    let mut worker = tokio::spawn(
        state
            .jobs
            .clone()
            .work_cluster_fragment_index_queue(state.transcode.clone()),
    );
    wait_for_chapter_probe(&state, &pause, &mut worker).await;

    let (status, manual) = call(
        &app,
        put(
            &format!("/api/v1/files/{}/timeline-annotations/credits", file.id),
            Some(&admin),
            json!({
                "start_ticks": 8_500_000, "end_ticks": 9_000_000, "timescale": 1000,
                "start_ms": 8_500_000, "end_ms": 9_000_000,
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{manual}");
    let (_, pending) = call(&app, chapter_decision(file.id, &admin)).await;
    assert_eq!(pending["markers"].as_array().expect("JSON array").len(), 1);
    assert_eq!(pending["markers"][0]["provenance"], "manual");

    pause.wait().await;
    worker.await.expect("chapter worker task");
    let (status, decision) = call(&app, chapter_decision(file.id, &admin)).await;
    assert_eq!(status, StatusCode::OK, "{decision}");
    let markers = decision["markers"].as_array().expect("JSON array");
    assert!(
        markers
            .iter()
            .any(|marker| marker["kind"] == "intro" && marker["provenance"] == "authored"),
        "{markers:?}"
    );
    let credits = markers
        .iter()
        .find(|marker| marker["kind"] == "credits")
        .expect("credits marker");
    assert_eq!(credits["start_ms"], 8_500_000);
    assert_eq!(credits["provenance"], "manual");
    assert_eq!(credits["confidence"], 1_000);
}

#[tokio::test]
async fn playback_chapter_probe_fences_replacements_and_confirms_chapterless_sources() {
    let (app, state) = test_state();
    configure_chapter_worker(&state).await;
    let admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    let dir = crate::test_tempdir().expect("test tempdir");
    let path = dir.path().join("replacement.mp4");
    write_chapter_fixture(&path, true);
    let original = catalogue_legacy_chapter_fixture(&state, seed.movie, &path).await;
    let old_identity = stream::annotation_source_identity(&original);
    let legacy = stream::annotation_set_from_markers(old_identity.clone(), &[]);
    state
        .store
        .put_timeline_annotation_set(original.id, 9_000_000, &legacy)
        .await
        .expect("put timeline annotation set");
    let (_, decision) = call(&app, chapter_decision(original.id, &admin)).await;
    assert_eq!(decision["markers"], json!([]));

    let pause = stream::pause_next_chapter_probe_for_test(&path, None);
    let mut worker = tokio::spawn(
        state
            .jobs
            .clone()
            .work_cluster_fragment_index_queue(state.transcode.clone()),
    );
    wait_for_chapter_probe(&state, &pause, &mut worker).await;
    let old_request = state
        .store
        .analysis_requests(10)
        .await
        .expect("analysis requests")
        .remove(0);
    let replacement_path = dir.path().join("new.mp4");
    write_chapter_fixture(&replacement_path, false);
    std::fs::rename(replacement_path, &path).expect("rename");
    let replacement = catalogue_legacy_chapter_fixture(&state, seed.movie, &path).await;
    assert_eq!(replacement.id, original.id);
    let identity = stream::annotation_source_identity(&replacement);
    assert_ne!(identity, old_identity);
    pause.wait().await;
    worker.await.expect("chapter worker task");
    assert!(state
        .store
        .timeline_annotation_set(replacement.id, &identity)
        .await
        .expect("timeline annotation set")
        .is_none());

    wait_out_chapter_attempt(&state, &old_request.request_id, 0).await;
    let (_, unknown) = call(&app, chapter_decision(replacement.id, &admin)).await;
    assert_eq!(unknown["markers"], json!([]));
    state
        .jobs
        .clone()
        .work_cluster_fragment_index_queue(state.transcode.clone())
        .await;
    let confirmed = state
        .store
        .timeline_annotation_set(replacement.id, &identity)
        .await
        .expect("timeline annotation set")
        .expect("chapterless probe published");
    assert_eq!(
        state
            .store
            .get_file_probe_chapters_json(replacement.id, replacement.size, replacement.mtime)
            .await
            .expect("get file probe chapters json")
            .as_deref(),
        Some("[]"),
        "the confirmed chapterless probe also backfills raw chapter consumers"
    );
    assert_eq!(confirmed.version, stream::CHAPTER_EVIDENCE_VERSION);
    assert!(confirmed
        .annotations
        .iter()
        .all(|marker| marker.provenance == plurx_core::segplan::AnnotationProvenance::Estimated));
    let (_, decision) = call(&app, chapter_decision(replacement.id, &admin)).await;
    assert!(decision["markers"]
        .as_array()
        .expect("JSON array")
        .iter()
        .all(|marker| marker["provenance"] == "estimated"));
    assert_eq!(
        decision["markers"].as_array().expect("JSON array").len(),
        confirmed.annotations.len()
    );
}

#[tokio::test]
async fn reconciliation_api_requires_admin_and_exact_apply_selection() {
    let (app, _state) = test_state();
    let admin = setup_admin(&app).await;
    let url = "/api/v1/analysis/reconcile";
    assert_eq!(
        call(&app, post(url, None, json!({}))).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, preview) = call(&app, post(url, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["candidates"], json!([]));
    for bad in [
        json!({"dry_run":false}),
        json!({"dry_run":false,"cursor":"old","candidates":[{"request_id":"x","candidate_id":"a".repeat(64)}]}),
        json!({"dry_run":false,"candidates":[{"request_id":"x","candidate_id":"bad"}]}),
        json!({"dry_run":true,"candidates":[{"request_id":"x","candidate_id":"a".repeat(64)}]}),
    ] {
        assert_eq!(
            call(&app, post(url, Some(&admin), bad)).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        call(&app, post(url, Some(&admin), json!({"force":true})))
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[tokio::test]
async fn seeded_write_surface() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;

    // Progress returns the updated watch state.
    let (st, w) = call(
        &app,
        post(
            &format!("/api/v1/items/{}/progress", s.ep),
            Some(&admin),
            json!({ "position_ms": 1000, "duration_ms": 9_000_000 }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w["position_ms"], 1000);

    // Mark watched / unwatched.
    assert_eq!(
        call(
            &app,
            post(
                &format!("/api/v1/items/{}/scrobble", s.movie),
                Some(&admin),
                json!({})
            )
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(
            &app,
            post(
                &format!("/api/v1/items/{}/unscrobble", s.movie),
                Some(&admin),
                json!({})
            )
        )
        .await
        .0,
        StatusCode::OK
    );
    // The legacy A/V endpoint still accepts an old client, but no longer
    // persists its correction into later plays.
    let (status, offset) = call(
        &app,
        put(
            &format!("/api/v1/files/{}/audio-offset", s.file),
            Some(&admin),
            json!({ "offset_ms": 250 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(offset["audio_offset_ms"], 250);
    assert_eq!(
        state
            .store
            .get_file(s.file)
            .await
            .expect("read file")
            .expect("file")
            .audio_offset_ms,
        0,
        "manual sync belongs to the active play, not the media file"
    );
    // A value left behind by an older server is ignored as well: opening
    // the title again always begins at neutral sync.
    state
        .store
        .set_file_audio_offset(s.file, 250)
        .await
        .expect("seed historical audio offset");
    let (status, decision) = call(
        &app,
        get(
            &format!(
                "/api/v1/files/{}/decision?vcodec=h264,hevc&acodec=aac&container=mp4&hdr=0",
                s.file
            ),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(decision["audio_offset_ms"], 0);

    // Analysis control is a separate durable queue, not an alias for the
    // synchronous ffprobe repair endpoint below. Keep the media worker
    // preempted so this request remains visibly queued for the status API.
    let _waiting_viewer = state.transcode.test_mark_live_waiting();
    assert_eq!(
        call(
            &app,
            post(
                &format!("/api/v1/files/{}/analysis", s.file),
                None,
                json!({ "force": false, "components": ["fragment_index"] }),
            ),
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let (status, requested) = call(
        &app,
        post(
            &format!("/api/v1/files/{}/analysis", s.file),
            Some(&admin),
            json!({ "force": false, "components": ["fragment_index"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{requested}");
    assert_eq!(requested["file_id"], s.file.to_string());
    assert_eq!(requested["state"], "queued");
    tokio::task::yield_now().await;
    let (status, analysis) = call(&app, get("/api/v1/analysis/jobs", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{analysis}");
    assert_eq!(analysis["rows"][0]["request_id"], requested["request_id"]);
    assert_eq!(analysis["rows"][0]["item_id"], s.ep.to_string());
    assert_eq!(analysis["rows"][0]["job_id"], "");
    assert_eq!(analysis["rows"][0]["disposition"], "working");
    assert_eq!(analysis["rows"][0]["action"], "none");
    assert_eq!(analysis["filtered_total"], 1);
    assert_eq!(analysis["page_size"], 25);
    assert!(analysis["next_cursor"].is_null());
    let (status, summary) = call(&app, get("/api/v1/analysis/summary", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(summary["paused"], false);
    assert_eq!(summary["queued"], 1);
    assert_eq!(summary["active"], 1);
    assert_eq!(summary["total"], 1);
    assert_eq!(summary["scope"], "active_and_recent_terminal");
    assert_eq!(summary["terminal_window"], 8192);
    assert_eq!(
        call(
            &app,
            get("/api/v1/analysis/jobs?filter=unknown", Some(&admin))
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(
            &app,
            get("/api/v1/analysis/jobs?cursor=not-a-cursor", Some(&admin))
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    let (_, activity) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    assert_eq!(activity["analysis"]["paused"], false);
    assert_eq!(activity["analysis"]["queued"], 1);
    assert_eq!(activity["analysis"]["active"], 1);
    assert_eq!(activity["analysis"]["total"], 1);
    let job_url = format!(
        "/api/v1/analysis/jobs/{}",
        requested["request_id"].as_str().expect("request id")
    );
    assert_eq!(
        call(&app, get(&job_url, None)).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, job) = call(&app, get(&job_url, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{job}");
    assert_eq!(job["state"], "queued");
    assert_eq!(job["component"], "fragment_index");
    let (status, canceled) = call(&app, delete(&job_url, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{canceled}");
    assert_eq!(canceled["state"], "canceled");
    assert!(canceled["cancel_requested"].as_bool().unwrap_or(false));
    let (status, retried) = call(
        &app,
        post(&format!("{job_url}/retry"), Some(&admin), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{retried}");
    assert_eq!(retried["state"], "queued");
    assert!(
        retried["job_id"].is_string(),
        "the retry response names its successor: {retried}"
    );
    assert_ne!(
        retried["job_id"], requested["request_id"],
        "an explicit retry is a successor generation, not a mutation of its tombstone"
    );

    // Bulk reopen. The dangerous reading of an empty body is the one
    // nobody asked for, so an empty body previews.
    assert_eq!(
        call(&app, post("/api/v1/analysis/reopen", None, json!({})))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    for bad in [json!({"limit": 0}), json!({"limit": 501})] {
        assert_eq!(
            call(&app, post("/api/v1/analysis/reopen", Some(&admin), bad))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        call(
            &app,
            post(
                "/api/v1/analysis/reopen",
                Some(&admin),
                json!({"component": "not_a_component"})
            )
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    // An unknown field is a caller who thinks they asked for something.
    assert_eq!(
        call(
            &app,
            post(
                "/api/v1/analysis/reopen",
                Some(&admin),
                json!({"dry_run": false, "force": true})
            )
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    // The cancelled tombstone left by the DELETE above is terminal, and
    // the successor `/retry` produced is `queued` — so nothing is
    // reopenable while that successor is alive. This is the property that
    // makes the button safe to press twice, and it is asserted before
    // anything is reopened rather than after.
    let (status, guarded) = call(
        &app,
        post("/api/v1/analysis/reopen", Some(&admin), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{guarded}");
    assert_eq!(guarded["dry_run"], true, "an empty body must not requeue");
    assert_eq!(
        guarded["reopened"], 0,
        "a terminal row with a live successor is not reopenable: {guarded}"
    );

    // Retire the successor, and the same file becomes reopenable.
    let successor_url = format!(
        "/api/v1/analysis/jobs/{}",
        retried["job_id"].as_str().expect("successor id")
    );
    assert_eq!(
        call(&app, delete(&successor_url, Some(&admin))).await.0,
        StatusCode::OK
    );
    let (status, preview) = call(
        &app,
        post("/api/v1/analysis/reopen", Some(&admin), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["dry_run"], true);
    assert!(
        preview["reopened"].as_u64().unwrap_or(0) >= 1,
        "a terminal row with no live successor is reopenable: {preview}"
    );
    assert_eq!(preview["files"], 1, "{preview}");
    assert_eq!(preview["scan_truncated"], false, "{preview}");
    assert_eq!(preview["stopped_at_headroom"], false, "{preview}");
    assert!(
        preview["rows"][0]["successor_id"].is_null(),
        "a preview has not created anything to name: {preview}"
    );
    let previewed_request = preview["rows"][0]["request_id"]
        .as_str()
        .expect("previewed request id")
        .to_owned();

    // A preview changes nothing, which is the whole promise of the
    // default: run it twice and get the same answer.
    let (_, again) = call(
        &app,
        post("/api/v1/analysis/reopen", Some(&admin), json!({})),
    )
    .await;
    assert_eq!(again["reopened"], preview["reopened"], "{again}");

    // Now actually reopen, and check a successor was created for the row
    // the preview named.
    let (status, done) = call(
        &app,
        post(
            "/api/v1/analysis/reopen",
            Some(&admin),
            json!({"dry_run": false, "limit": 5}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["dry_run"], false);
    assert_eq!(done["reopened"], preview["reopened"], "{done}");
    assert_eq!(done["skipped_unavailable"], 0, "{done}");
    let successor = done["rows"][0]["successor_id"]
        .as_str()
        .expect("a reopen names the generation it created")
        .to_owned();
    assert_ne!(successor, previewed_request, "a successor is a new row");
    let (status, reopened_job) = call(
        &app,
        get(&format!("/api/v1/analysis/jobs/{successor}"), Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reopened_job}");
    assert_eq!(reopened_job["state"], "queued", "{reopened_job}");
    // The tombstone is still there: reopening is a successor, not an edit.
    let (status, tombstone) = call(
        &app,
        get(
            &format!("/api/v1/analysis/jobs/{previewed_request}"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tombstone}");
    assert!(
        matches!(tombstone["state"].as_str(), Some("failed" | "canceled")),
        "{tombstone}"
    );

    // And pressing again is a no-op, because the successor it just made
    // is alive. This is the regression that would otherwise re-force an
    // already-indexed library on every press.
    let (_, pressed_twice) = call(
        &app,
        post(
            "/api/v1/analysis/reopen",
            Some(&admin),
            json!({"dry_run": false, "limit": 5}),
        ),
    )
    .await;
    assert_eq!(
        pressed_twice["reopened"], 0,
        "a second press must not re-request work it already reopened: {pressed_twice}"
    );
    assert_eq!(pressed_twice["skipped_unavailable"], 0, "{pressed_twice}");

    // A component filter that matches nothing returns nothing rather than
    // whatever happened to be on the first page.
    let (_, filtered) = call(
        &app,
        post(
            "/api/v1/analysis/reopen",
            Some(&admin),
            json!({"component": "skip_markers"}),
        ),
    )
    .await;
    assert_eq!(filtered["reopened"], 0, "{filtered}");

    // The earlier control scenario intentionally left a fragment request
    // queued. Retire it before letting this test's worker run; otherwise
    // that unrelated source read owns the sole maintenance slot while the
    // semantic rebuild below waits behind it.
    let (status, retired) = call(
        &app,
        delete(&format!("/api/v1/analysis/jobs/{successor}"), Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{retired}");

    // Manual semantic boundaries are a separate, revision-fenced admin
    // action. A rebuild cannot implicitly opt into discarding one.
    let manual_url = format!("/api/v1/files/{}/timeline-annotations/credits", s.file);
    let manual_body = json!({
        "start_ticks": 8_500_000,
        "end_ticks": 9_000_000,
        "timescale": 1000,
        "start_ms": 8_500_000,
        "end_ms": 9_000_000,
    });
    assert_eq!(
        call(&app, put(&manual_url, None, manual_body.clone()))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let (status, manual) = call(&app, put(&manual_url, Some(&admin), manual_body.clone())).await;
    assert_eq!(status, StatusCode::OK, "{manual}");
    assert_eq!(manual["revision"], 1);
    assert_eq!(manual["provenance"], "manual");

    // A forced semantic rebuild is a new queued generation and must not
    // clear the manual correction above.
    let (status, marker_rebuild) = call(
        &app,
        post(
            &format!("/api/v1/files/{}/analysis", s.file),
            Some(&admin),
            json!({ "force": true, "components": ["skip_markers"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{marker_rebuild}");
    assert_eq!(marker_rebuild["jobs"][0]["component"], "skip_markers");
    let marker_job = marker_rebuild["jobs"][0]["job_id"]
        .as_str()
        .expect("marker job id")
        .to_owned();
    drop(_waiting_viewer);
    state
        .jobs
        .clone()
        .work_cluster_fragment_index_queue(state.transcode.clone())
        .await;
    let marker_url = format!("/api/v1/analysis/jobs/{marker_job}");
    let mut marker_status = serde_json::Value::Null;
    for _ in 0..50 {
        state
            .jobs
            .clone()
            .work_cluster_fragment_index_queue(state.transcode.clone())
            .await;
        marker_status = call(&app, get(&marker_url, Some(&admin))).await.1;
        if marker_status["state"] == "published" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let all_analysis = call(&app, get("/api/v1/analysis/jobs", Some(&admin)))
        .await
        .1;
    assert_eq!(
        marker_status["state"], "published",
        "{marker_status}; all={all_analysis}"
    );
    let marker_offers = || {
        crate::telemetry::prometheus()
            .lines()
            .find_map(|line| {
                line.strip_prefix("plurx_playback_marker_actions_total{action=\"offer\"} ")
            })
            .and_then(|value| value.parse::<u64>().ok())
            .expect("marker offer metric")
    };
    let offers_before_decision = marker_offers();
    let (status, decision) = call(
        &app,
        get(
            &format!(
                "/api/v1/files/{}/decision?vcodec=h264,hevc&acodec=aac&container=mp4&hdr=0",
                s.file
            ),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{decision}");
    assert_eq!(
        marker_offers(),
        offers_before_decision,
        "returning a marker decision is not a user-visible offer"
    );
    let credits = decision["markers"]
        .as_array()
        .expect("markers")
        .iter()
        .find(|marker| marker["kind"] == "credits")
        .expect("credits marker");
    assert_eq!(credits["start_ms"], 8_500_000);
    assert_eq!(credits["provenance"], "manual");
    assert_eq!(credits["confidence"], 1_000);
    assert_eq!(
        call(
            &app,
            post(
                "/api/v1/client-log",
                Some(&admin),
                json!({
                    "level": "info",
                    "event": "marker_offer",
                    "message": "playback marker offered",
                    "detail": "credits",
                    "ua": "contract client"
                }),
            ),
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    for _ in 0..50 {
        if marker_offers() == offers_before_decision + 1 {
            break;
        }
        // The handler records telemetry in a detached task. A bare yield
        // does not guarantee that task is polled, especially when LLVM
        // coverage instrumentation changes the scheduler's timing.
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(marker_offers(), offers_before_decision + 1);
    state
        .refresh_store_metrics()
        .await
        .expect("refresh analysis metrics");
    let (_, metrics) = call_text(&app, get("/metrics", None)).await;
    assert!(metrics.contains(
            "plurx_analysis_queue_depth{state=\"published\",component=\"skip_markers\",priority=\"forced\",trigger=\"admin\"} 1"
        ));
    assert!(metrics.contains(
        "plurx_analysis_markers{kind=\"credits\",provenance=\"manual\",confidence=\"high\"} 1"
    ));

    assert_eq!(
        call(
            &app,
            delete_json(
                &manual_url,
                Some(&admin),
                json!({
                    "revision": 1,
                    "confirm_discard_manual_override": false,
                }),
            ),
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    let (status, corrected) = call(&app, put(&manual_url, Some(&admin), manual_body)).await;
    assert_eq!(status, StatusCode::OK, "{corrected}");
    assert_eq!(corrected["revision"], 2);
    assert_eq!(
        call(
            &app,
            delete_json(
                &manual_url,
                Some(&admin),
                json!({
                    "revision": 1,
                    "confirm_discard_manual_override": true,
                }),
            ),
        )
        .await
        .0,
        StatusCode::CONFLICT,
        "a stale confirmation cannot erase the corrected revision"
    );
    assert_eq!(
        call(
            &app,
            delete_json(
                &manual_url,
                Some(&admin),
                json!({
                    "revision": 2,
                    "confirm_discard_manual_override": true,
                }),
            ),
        )
        .await
        .0,
        StatusCode::OK
    );

    // Progress on a missing item → 404.
    assert_eq!(
        call(
            &app,
            post(
                "/api/v1/items/424242/progress",
                Some(&admin),
                json!({ "position_ms": 1 })
            )
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );

    // Reanalyze: admin-only, 404 for an item that isn't there, and for a
    // real item it reports per-file rather than pretending to succeed. The
    // seeded file is 35 placeholder bytes, so ffprobe refuses it — which is
    // exactly the shape this endpoint exists to report honestly.
    assert_eq!(
        call(
            &app,
            post(
                &format!("/api/v1/items/{}/reanalyze", s.movie),
                None,
                json!({})
            )
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &app,
            post("/api/v1/items/999999/reanalyze", Some(&admin), json!({}))
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    // Nothing to analyze is a 400 that says so, not a cheerful empty report.
    // (The seed hangs its one file off the episode — same path, so the
    // upsert moved it — which makes the movie the natural case here.)
    assert_eq!(
        call(
            &app,
            post(
                &format!("/api/v1/items/{}/reanalyze", s.movie),
                Some(&admin),
                json!({})
            )
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    // The seed records the file at its real size and mtime, so reanalyze
    // admits a durable leaf probe and waits for it; run the probe worker the
    // daemon runs (main.rs) so that job executes as it would in production.
    let probe_shutdown = tokio_util::sync::CancellationToken::new();
    let probe_worker = tokio::spawn(crate::source_probe::run(
        state.probe_deps(),
        probe_shutdown.clone(),
    ));
    let (st, report) = call(
        &app,
        post(
            &format!("/api/v1/items/{}/reanalyze", s.ep),
            Some(&admin),
            json!({}),
        ),
    )
    .await;
    probe_shutdown.cancel();
    probe_worker.await.expect("probe worker joins");
    assert_eq!(st, StatusCode::OK, "body: {report:?}");
    assert_eq!(report["attempted"], 1);
    assert_eq!(report["repaired"], 0, "placeholder bytes are not media");
    assert_eq!(report["still_failing"], 1);
    assert!(
        report["problems"][0]
            .as_str()
            .is_some_and(|p| p.contains("Heat.mp4")),
        "the file that failed is named: {report:?}"
    );

    // Refresh artwork: reanalyze's sibling, same auth and the same 404. No
    // TMDB key is configured in this fixture, so the pass has nothing to
    // ask — the endpoint still has to answer honestly rather than error.
    assert_eq!(
        call(
            &app,
            post(
                &format!("/api/v1/items/{}/refresh-artwork", s.movie),
                None,
                json!({})
            )
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &app,
            post(
                "/api/v1/items/999999/refresh-artwork",
                Some(&admin),
                json!({})
            )
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let (st, art) = call(
        &app,
        post(
            &format!("/api/v1/items/{}/refresh-artwork", s.movie),
            Some(&admin),
            json!({}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "body: {art:?}");
    assert!(art["poster"].is_null(), "no provider key, no poster");

    // Schedules: minutes, 0 = off, and a floor under anything non-zero so a
    // dropdown can't turn a NAS into a treadmill.
    assert_eq!(
        call(
            &app,
            put(
                &format!("/api/v1/libraries/{}/schedule", s.lib),
                Some(&admin),
                json!({ "scan_interval_mins": 5 })
            )
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    let (st, lib) = call(
        &app,
        put(
            &format!("/api/v1/libraries/{}/schedule", s.lib),
            Some(&admin),
            json!({ "scan_interval_mins": 360, "refresh_interval_mins": 10080 }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(lib["scan_interval_mins"], 360);
    assert_eq!(lib["refresh_interval_mins"], 10080);
    // Readable back through the library list, which is where the settings
    // page gets the value it renders.
    let (_, libs) = call(&app, get("/api/v1/libraries", Some(&admin))).await;
    assert_eq!(libs[0]["scan_interval_mins"], 360);
    // Turning it off is an ordinary update, not a special case.
    let (_, lib) = call(
        &app,
        put(
            &format!("/api/v1/libraries/{}/schedule", s.lib),
            Some(&admin),
            json!({ "scan_interval_mins": 0, "refresh_interval_mins": 0 }),
        ),
    )
    .await;
    assert_eq!(lib["scan_interval_mins"], 0);

    // Scan-at-startup is a plain boolean round-trip through the same
    // settings endpoint, off unless asked for.
    let (_, before) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(before["scan_on_startup"], false);
    assert_eq!(before["offline_enabled"], true);
    assert_eq!(before["offline_max_gb"], 25);
    assert_eq!(before["offline_max_gb_per_user"], 15);
    assert_eq!(before["offline_max_rows_per_user"], 50);
    assert_eq!(before["hls_typeless_sliding"], true);
    // The artwork sweep is the one job that reads back as on before
    // anybody has touched it. A 0 here would mean a fresh install never
    // repairs a poster it failed to download.
    assert_eq!(before["artwork_retry_mins"], 30);
    let (st, after) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "scan_on_startup": true, "probe_retry_mins": 1440,
                        "artwork_retry_mins": 0, "offline_enabled": false,
                        "offline_max_gb": 40, "offline_max_gb_per_user": 20,
                        "offline_max_rows_per_user": 75,
                        "hls_typeless_sliding": false }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(after["scan_on_startup"], true);
    assert_eq!(after["probe_retry_mins"], 1440);
    assert_eq!(after["offline_enabled"], false);
    assert_eq!(after["offline_max_gb"], 40);
    assert_eq!(after["offline_max_gb_per_user"], 20);
    assert_eq!(after["offline_max_rows_per_user"], 75);
    assert_eq!(
        after["hls_typeless_sliding"], true,
        "a legacy setting cannot change the rolling playlist contract"
    );
    assert_eq!(
        after["artwork_retry_mins"], 0,
        "an explicit 0 must survive the default, or the job cannot be turned off"
    );

    // Settings round-trip.
    assert_eq!(
        call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                json!({
                    "tmdb_api_key": "key",
                    "omdb_api_key": "",
                    "default_audio_lang": "eng",
                    "default_sub_lang": "eng",
                    "sub_mode": "always"
                })
            )
        )
        .await
        .0,
        StatusCode::OK
    );

    // Update the seeded library, then create + delete a second one.
    assert_eq!(
        call(
            &app,
            put(
                &format!("/api/v1/libraries/{}", s.lib),
                Some(&admin),
                json!({ "name": "Films", "kind": "movies", "paths": ["/media"] })
            )
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, made) = call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "TV", "kind": "shows", "paths": ["/tv"] }),
        ),
    )
    .await;
    let made_id = made["id"].as_i64().expect("id");
    assert_eq!(
        call(
            &app,
            delete(&format!("/api/v1/libraries/{made_id}"), Some(&admin))
        )
        .await
        .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn analysis_job_retry_refuses_a_changed_source_revision() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let (status, requested) = call(
        &app,
        post(
            &format!("/api/v1/files/{}/analysis", seeded.file),
            Some(&admin),
            json!({ "force": false, "components": ["fragment_index"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{requested}");
    let job_url = format!(
        "/api/v1/analysis/jobs/{}",
        requested["request_id"].as_str().expect("request id")
    );
    assert_eq!(
        call(&app, delete(&job_url, Some(&admin))).await.0,
        StatusCode::OK
    );

    let current = state
        .store
        .get_file(seeded.file)
        .await
        .expect("read source")
        .expect("source");
    assert_eq!(
        state
            .store
            .upsert_file(
                current.item_id,
                &current.path.to_string_lossy(),
                current.size + 1,
                current.mtime + 1,
                &plurx_core::domain::ProbeResult::default(),
            )
            .await
            .expect("replace source revision"),
        seeded.file
    );
    let (status, conflict) = call(
        &app,
        post(&format!("{job_url}/retry"), Some(&admin), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
}

#[tokio::test]
async fn both_progress_routes_use_the_coalescer_and_dated_writes_win() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let user_id = state
        .store
        .list_users()
        .await
        .expect("users")
        .into_iter()
        .find(|user| user.is_admin)
        .expect("admin user")
        .id;

    let api_progress = |position_ms: i64, recorded_at: Option<i64>| {
        post(
            &format!("/api/v1/items/{}/progress", seeded.movie),
            Some(&admin),
            json!({
                "position_ms": position_ms,
                "duration_ms": 9_000_000,
                "recorded_at": recorded_at,
            }),
        )
    };
    call(&app, api_progress(1_000, None)).await;
    let (_, coalesced) = call(&app, api_progress(50_000, None)).await;
    assert_eq!(
        coalesced["position_ms"], 1_000,
        "the HTTP body remains the coherent durable row while a beat is pending"
    );
    assert_eq!(
        state
            .store
            .watch_state(user_id, seeded.movie)
            .await
            .expect("watch state")
            .expect("watch row")
            .position_ms,
        1_000,
        "the second REST beat must take the coalescer path"
    );

    let imported_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("Unix clock")
        .as_secs() as i64;
    call(&app, api_progress(80_000, Some(imported_at))).await;
    state.progress.drain().await.expect("drain stale beat");
    assert_eq!(
        state
            .store
            .watch_state(user_id, seeded.movie)
            .await
            .expect("watch state")
            .expect("watch row")
            .position_ms,
        80_000,
        "the dated bypass must invalidate an older pending beat"
    );

    let plex = |position_ms: i64| {
        Request::builder()
            .uri(format!(
                "/:/timeline?ratingKey={}&time={position_ms}&duration=9000000",
                seeded.ep
            ))
            .header("x-plex-token", &admin)
            .body(Body::empty())
            .expect("Plex timeline request")
    };
    assert!(status_of(&app, plex(1_000)).await.is_success());
    assert!(status_of(&app, plex(60_000)).await.is_success());
    state.progress.drain().await.expect("drain Plex beat");
    assert_eq!(
        state
            .store
            .watch_state(user_id, seeded.ep)
            .await
            .expect("Plex watch state")
            .expect("Plex watch row")
            .position_ms,
        60_000,
        "the Plex timeline must share the coalescer"
    );
}

#[tokio::test]
async fn a_progressive_streams_status_is_private_to_its_owner() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;

    // Nothing registered: not found, not an empty success. The player uses
    // the difference to decide whether it has a server to report on at all.
    assert_eq!(
        call(&app, get("/api/v1/stream/pb-1-s1/status", Some(&admin)))
            .await
            .0,
        StatusCode::NOT_FOUND
    );

    // The id is the client's own playback id rather than a capability, so
    // it is guessable by construction — ownership is what protects it.
    let (_stream, _guard) =
        state
            .streams
            .register("pb-1-s1", 9999, ("someone-else", None), 42, 5, 4.0);
    assert_eq!(
        call(&app, get("/api/v1/stream/pb-1-s1/status", Some(&admin)))
            .await
            .0,
        StatusCode::NOT_FOUND,
        "another user's stream is not visible"
    );
    assert_eq!(
        call(&app, get("/api/v1/stream/pb-1-s1/status", None))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
}

/// The registry is filled from the detached task the delivery seam
/// spawns, because the request that triggers it is busy writing a film to
/// a socket. Wait for it the way the activity page does — by looking again
/// — rather than by sleeping a guessed interval and hoping.
async fn settled_deliveries(app: &Router, token: &str, want: usize) -> Vec<Value> {
    for _ in 0..200 {
        let (_, page) = call(app, get("/api/v1/activity/detail", Some(token))).await;
        let rows = page["deliveries"].as_array().cloned().unwrap_or_default();
        if rows.len() >= want {
            return rows;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let (_, page) = call(app, get("/api/v1/activity/detail", Some(token))).await;
    page["deliveries"].as_array().cloned().unwrap_or_default()
}

/// One ranged direct-play request must be a 206. The body of a 206 is left
/// unread, as a seeking player abandons it; anything else fails with its body
/// and every local-direct refusal the server logged, so a CI failure names
/// the refusing step instead of a bare status.
async fn assert_direct_range_served(
    app: &Router,
    uri: &str,
    from: u64,
    to: u64,
    refusals: &crate::logbuf::LogBuffer,
) {
    let response = app.clone().oneshot(ranged(uri, from, to)).await.expect("r");
    let status = response.status();
    if status == StatusCode::PARTIAL_CONTENT {
        return;
    }
    let body = response
        .into_body()
        .collect()
        .await
        .map(|body| String::from_utf8_lossy(&body.to_bytes()).into_owned())
        .unwrap_or_else(|error| format!("<unreadable body: {error}>"));
    let stages: Vec<String> = refusals
        .tail("WARN", 64)
        .into_iter()
        .filter(|entry| entry.target == "plurxd::transcode")
        .map(|entry| entry.message)
        .collect();
    assert_eq!(
        status,
        StatusCode::PARTIAL_CONTENT,
        "bytes={from}-{to}: body {body:?}; refusals {stages:#?}"
    );
}

fn ranged(uri: &str, from: u64, to: u64) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .header("range", format!("bytes={from}-{to}"))
        .body(Body::empty())
        .expect("req")
}

/// Serving refuses bytes whose length disagrees with the catalogue.
///
/// This is the rule the content seed spent months violating — it recorded
/// 42 bytes for a 35-byte placeholder, and every direct play, range read
/// and Plex part read of that fixture answered 404 for it. One test worked
/// around it by truncating the file to the recorded size; nothing asserted
/// the rule itself, so the fix for the seed could have been "relax the
/// guard" and no test would have objected.
#[tokio::test]
async fn serving_refuses_a_file_whose_length_left_its_recorded_size_behind() {
    let (app, state, _runtime) = test_state_with_runtime().await;
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let uri = format!("/api/v1/files/{}/direct?token={admin}", seeded.file);
    assert!(
        status_of(&app, get(&uri, None)).await.is_success(),
        "the seed records the length it wrote",
    );

    let file = state
        .store
        .get_file(seeded.file)
        .await
        .expect("query seeded file")
        .expect("seeded file");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&file.path)
        .expect("open placeholder")
        .set_len(file.size as u64 + 7)
        .expect("grow past the recorded size");
    assert_eq!(
        status_of(&app, get(&uri, None)).await,
        StatusCode::NOT_FOUND,
        "bytes that outgrew their scan are not this file",
    );
}

#[tokio::test]
async fn original_download_supports_ranges_without_registering_playback() {
    let (app, state, _runtime) = test_state_with_runtime().await;
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let uri = format!("/api/v1/files/{}/download?token={admin}", seeded.file);
    let response = app
        .clone()
        .oneshot(ranged(&uri, 0, 1))
        .await
        .expect("download");
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        response.headers()[axum::http::header::CONTENT_DISPOSITION],
        "attachment"
    );
    let (_, activity) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    assert!(activity["deliveries"]
        .as_array()
        .expect("deliveries")
        .is_empty());
    let unauthenticated = format!("/api/v1/files/{}/download", seeded.file);
    assert_eq!(
        app.oneshot(ranged(&unauthenticated, 0, 1))
            .await
            .expect("denied")
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

/// Row 8's direct-play numerator is the body the real handler hands the
/// connection: a GET adds exactly the bytes its body carried, whole or
/// ranged, under `direct_play`; a HEAD and a 416 carry no media and add
/// nothing. Counted on this test's thread, so the rest of the suite
/// cannot make it pass.
#[tokio::test]
async fn a_direct_play_get_credits_exactly_its_body_to_delivered_bytes() {
    use crate::telemetry::delivered_bytes_on_this_thread;
    let (app, state, _runtime) = test_state_with_runtime().await;
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;
    let uri = format!("/api/v1/files/{}/direct?token={admin}", s.file);
    let body_of = |response: axum::response::Response| async move {
        axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body")
            .len() as u64
    };

    let before = delivered_bytes_on_this_thread("direct_play");
    let ranged_response = app.clone().oneshot(ranged(&uri, 0, 9)).await.expect("r");
    assert_eq!(ranged_response.status(), StatusCode::PARTIAL_CONTENT);
    let ranged_len = body_of(ranged_response).await;
    assert_eq!(ranged_len, 10);
    assert_eq!(
        delivered_bytes_on_this_thread("direct_play") - before,
        ranged_len,
        "a ranged GET credits the bytes its body carried"
    );

    let whole = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(&uri)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("r");
    assert_eq!(whole.status(), StatusCode::OK);
    let whole_len = body_of(whole).await;
    assert!(
        whole_len > ranged_len,
        "the whole file is longer than the range"
    );
    assert_eq!(
        delivered_bytes_on_this_thread("direct_play") - before,
        ranged_len + whole_len,
        "a whole GET credits the file"
    );

    let counted = delivered_bytes_on_this_thread("direct_play");
    let head = app
        .clone()
        .oneshot(
            Request::builder()
                .method("HEAD")
                .uri(&uri)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("r");
    assert!(head.status().is_success(), "{}", head.status());
    body_of(head).await;
    let unsatisfiable = app
        .clone()
        .oneshot(ranged(&uri, 10_000, 20_000))
        .await
        .expect("r");
    assert_eq!(unsatisfiable.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    body_of(unsatisfiable).await;
    assert_eq!(
        delivered_bytes_on_this_thread("direct_play"),
        counted,
        "neither a HEAD nor a 416 is media delivered"
    );
    for other in ["remux", "transcode", "unknown"] {
        assert_eq!(
            delivered_bytes_on_this_thread(other),
            0,
            "direct play credited {other}"
        );
    }
}

/// Direct play is a *storm* of ranged 206s, not a connection: a seeking
/// browser makes dozens of short requests against one file. One row per
/// request would put a dozen phantom viewers on the activity page for one
/// person on one sofa, which is the whole reason the registry is keyed by
/// the player rather than the request.
#[tokio::test]
async fn a_direct_play_is_one_viewer_however_many_ranges_it_takes() {
    // A refused range names the step that refused it (a warn under
    // `plurxd::transcode`); keep those lines for the assertion message.
    let refusals = Arc::new(crate::logbuf::LogBuffer::new(256));
    let _capture = crate::logbuf::capture_for_test(&refusals);
    let (app, state, _runtime) = test_state_with_runtime().await;
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;

    let uri = format!("/api/v1/files/{}/direct?token={admin}", s.file);
    for from in 0..12u64 {
        assert_direct_range_served(&app, &uri, from, from + 1, &refusals).await;
    }

    let began = std::time::Instant::now();
    let rows = settled_deliveries(&app, &admin, 1).await;
    let visible_in = began.elapsed();
    eprintln!("direct play visible {visible_in:?} after the last range request");
    assert!(
        visible_in < crate::delivery::BEACON_INTERVAL,
        "a start must show up inside one beacon, not on the next one: {visible_in:?}"
    );
    assert_eq!(rows.len(), 1, "twelve requests, one viewer: {rows:?}");
    assert_eq!(rows[0]["method"], "direct");
    // `seed_content` re-upserts this path onto the episode, so the file's
    // item is "The Target" — the title is resolved from the file, not
    // assumed from whatever created it.
    assert_eq!(rows[0]["title"], "The Target");
    assert_eq!(rows[0]["user"], "paul");
    assert_eq!(rows[0]["file_id"], s.file);
    assert!(
        rows[0]["session_id"].is_null(),
        "direct play holds no session — that is the point"
    );

    // And nothing was invented on the old array to say so.
    let (_, page) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    assert!(
        page["sessions"].as_array().expect("sessions").is_empty(),
        "the sessions array still means HLS sessions: {page}"
    );

    // Two beats of silence is a quiet player, not a gone one.
    state
        .direct_plays
        .backdate(crate::delivery::BEACON_INTERVAL * 2);
    assert_eq!(
        settled_deliveries(&app, &admin, 1).await.len(),
        1,
        "a missed beacon must not evict somebody who is still watching"
    );
    // The rest of the timeout, with no beacon and no range request, is a
    // closed tab — which announces nothing, so silence is all there is.
    state
        .direct_plays
        .backdate(crate::delivery::IDLE_TIMEOUT - crate::delivery::BEACON_INTERVAL * 2);
    let (_, page) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    assert!(
        page["deliveries"].as_array().expect("array").is_empty(),
        "expired after the idle timeout: {page}"
    );

    // The progress beacon alone keeps a paused player listed — it has
    // buffered the rest of the film and will not fetch another byte.
    assert_direct_range_served(&app, &uri, 0, 1, &refusals).await;
    assert_eq!(settled_deliveries(&app, &admin, 1).await.len(), 1);
    state
        .direct_plays
        .backdate(crate::delivery::IDLE_TIMEOUT - std::time::Duration::from_secs(1));
    let (st, _) = call(
        &app,
        post(
            &format!("/api/v1/items/{}/progress", s.ep),
            Some(&admin),
            json!({ "position_ms": 60_000, "duration_ms": 9_000_000 }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    state
        .direct_plays
        .backdate(std::time::Duration::from_secs(2));
    let (_, page) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    assert_eq!(
        page["deliveries"].as_array().expect("array").len(),
        1,
        "the beacon reset the clock a range request never would have: {page}"
    );
}

// These tests check which engine serves the request. On a loaded runner
// the 10 s create allowance can expire while that engine is still starting.
// Follow the player by joining the same owner with the same request ID.
async fn start_recovery_copy(
    app: &Router,
    admin: &str,
    file: i64,
    playback_id: &str,
) -> (StatusCode, Value) {
    let uri = format!("/api/v1/files/{file}/hls/sessions");
    let request = json!({
        "playback_id": playback_id,
        "request_id": format!("{playback_id}-attempt"),
        "copy": true
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    loop {
        let (status, body) = call(app, post(&uri, Some(admin), request.clone())).await;
        if status != StatusCode::SERVICE_UNAVAILABLE
            || body["code"] != "startup_timeout"
            || std::time::Instant::now() >= deadline
        {
            return (status, body);
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

/// The shipped default, which no test had ever asserted.
///
/// Not "never run" — the integration tests spawn real `plurxd` binaries,
/// so `cfg(not(test))` and this default have been executing in CI all
/// along. What had never happened is a VOD prerequisite refusal in front
/// of it with an assertion on the other side.
///
/// `live_hls_recovery_enabled` used to read `== Some("1")` under
/// `cfg(test)` and `!= Some("0")` otherwise, so every VOD-refusal
/// regression in this file described the opposite of what the fleet does:
/// with the setting absent, a typed prerequisite refusal is answered by
/// the retained live engine, not returned to the client. Four tests
/// changed answer when the two were unified, and each of them now says
/// which policy it is asserting. This one asserts the default.
///
/// It also pins the attribution. The engine spends encode time on this
/// node; before this, a session it served appeared in a log line and
/// nowhere else — no metric, no admin surface, nothing that would let an
/// operator watching a busy GPU find out what was running or that a
/// switch existed.
#[tokio::test]
async fn the_shipped_default_answers_an_index_refusal_with_the_retained_engine() {
    crate::transcode::require_ffmpeg();
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;
    prepare_vod_copy_fixture(&state, s.file, 16).await;
    assert!(
        state
            .store
            .forget_fragment_index(s.file)
            .await
            .expect("remove fixture index"),
        "the default-recovery setup must reach an index refusal"
    );
    assert!(
        state
            .store
            .get_setting(plurx_core::store::keys::VOD_LIVE_RECOVERY)
            .await
            .expect("setting read")
            .is_none(),
        "this test is about the absent-setting default; it must not be written first"
    );

    let before = crate::transcode::live_recovery_snapshot();

    // The absent index is a typed VOD prerequisite refusal, so the shipped
    // default answers it with the retained engine.
    let (status, body) = start_recovery_copy(&app, &admin, s.file, "pb-default-recovery").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the shipped default serves the retained engine rather than refusing: {body}"
    );
    assert_eq!(body["vod"], false, "{body}");

    // Monotone, not exact. These are process-global counters shared with
    // every other test in this binary, and three `transcode::tests`
    // creates increment index 0 on their own; an exact delta here would
    // be a flake whose message points at this route rather than at the
    // fixture that moved underneath it.
    let after = crate::transcode::live_recovery_snapshot();
    assert!(
        after[1] > before[1],
        "a session the retained engine served must be attributable to the reason it was \
             chosen, or an operator watching this node encode has nothing to read"
    );

    // And it is readable from outside the process, which is the half a
    // log line never had — including the exposition's own headers, since
    // a body with samples and no TYPE line is not a scrape.
    let exposition = crate::transcode::live_recovery_prometheus();
    assert!(
        exposition.starts_with(
            "# HELP plurx_live_hls_recovery_sessions_total Sessions served by the retained \
                 live-HLS engine, by why it was chosen.\n# TYPE \
                 plurx_live_hls_recovery_sessions_total counter\n"
        ),
        "{exposition}"
    );
    for label in [
        "requested_live",
        "vod_index_pending",
        "vod_transcode_unavailable",
        "vod_subtitle_burn_unavailable",
        "vod_source_unsupported",
    ] {
        assert!(
            exposition.contains(&format!(
                "plurx_live_hls_recovery_sessions_total{{reason=\"{label}\"}} "
            )),
            "every reason keeps a sample so a zero is visible as a zero: {exposition}"
        );
    }

    // The exposition has to reach `/metrics`, which is where an operator
    // reads it. Nothing else asserted that it is wired in.
    let scrape = app
        .clone()
        .oneshot(get("/metrics", Some(&admin)))
        .await
        .expect("metrics");
    let scrape = String::from_utf8(
        axum::body::to_bytes(scrape.into_body(), usize::MAX)
            .await
            .expect("metrics body")
            .to_vec(),
    )
    .expect("utf8");
    assert!(
        scrape.contains("plurx_live_hls_recovery_sessions_total{reason=\"vod_index_pending\"}"),
        "the family must appear in the scrape, not only in the function that builds it"
    );

    // Do not leave an encoder running: this binary is CPU-sensitive and a
    // stray ffmpeg has tipped timing-bound tests elsewhere.
    state
        .transcode
        .stop_session(
            body["session_id"].as_str().expect("session id"),
            "test cleanup",
        )
        .await;
}

/// S-05: with VOD switched off (`playback.vod_presentation=0`) the
/// rolling engine is the only presentation left, so an ordinary create
/// is served by it and attributed to `vod_disabled`. The surface
/// contract's `vod_disabled` row (`stopped`, start-only) still has a
/// source: the answer reaches a client when the operator has also
/// switched live recovery off (and on a VOD-only compatibility request).
#[tokio::test]
async fn vod_switched_off_is_served_by_the_retained_engine_unless_recovery_is_off() {
    crate::transcode::require_ffmpeg();
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;
    prepare_vod_copy_fixture(&state, s.file, 16).await;
    state
        .store
        .put_setting(plurx_core::store::keys::VOD_PRESENTATION, "0")
        .await
        .expect("switch VOD off");
    let reason = crate::transcode::LIVE_RECOVERY_LABELS
        .iter()
        .position(|label| *label == "vod_disabled")
        .expect("vod_disabled is a recovery reason");
    let before = crate::transcode::live_recovery_snapshot();

    let (status, body) = call(
        &app,
        post(
            &format!("/api/v1/files/{}/hls/sessions", s.file),
            Some(&admin),
            json!({ "playback_id": "pb-vod-off", "copy": true }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "VOD switched off must not fail playback: {body}"
    );
    assert_eq!(body["vod"], false, "{body}");
    assert!(
        crate::transcode::live_recovery_snapshot()[reason] > before[reason],
        "the session is attributed to the switch that chose it"
    );
    state
        .transcode
        .stop_session(
            body["session_id"].as_str().expect("session id"),
            "test cleanup",
        )
        .await;

    state
        .store
        .put_setting(plurx_core::store::keys::VOD_LIVE_RECOVERY, "0")
        .await
        .expect("switch live recovery off");
    let (status, body) = call(
        &app,
        post(
            &format!("/api/v1/files/{}/hls/sessions", s.file),
            Some(&admin),
            json!({ "playback_id": "pb-vod-off-no-recovery", "copy": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["code"], "vod_disabled", "{body}");
}

/// All four routes at once, each under its own name, from the three places
/// that actually know: the transcode manager, the progressive registry,
/// and the direct-play registry that S2 added because nothing else held
/// one. Each row disappears the way its delivery ends.
#[tokio::test]
async fn every_delivery_method_is_listed_under_its_own_name() {
    crate::transcode::require_ffmpeg();
    let (app, state, runtime) = test_state_with_runtime().await;
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;
    // Every HLS row must come from immutable VOD, never live recovery.
    state
        .store
        .put_setting(plurx_core::store::keys::VOD_LIVE_RECOVERY, "0")
        .await
        .expect("pin the refusal policy this test is about");
    // Progressive remux is intentionally allowed to run at several times
    // realtime. Keep enough source behind it that the response-owned
    // activity guard cannot reach EOF while the VOD session starts under
    // the fully parallel test binary.
    prepare_vod_copy_fixture(&state, s.file, 120).await;

    // 1. direct — a range request, no session anywhere.
    let status = app
        .clone()
        .oneshot(ranged(
            &format!("/api/v1/files/{}/direct?token={admin}", s.file),
            0,
            3,
        ))
        .await
        .expect("r")
        .status();
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);

    // 2. remux — the response body owns the registration, so holding the
    // response is holding the stream open, exactly as a player does.
    let remux = app
        .clone()
        .oneshot(get(
            &format!("/api/v1/files/{}/stream.mp4?stream=pb-remux", s.file),
            Some(&admin),
        ))
        .await
        .expect("r");
    assert_eq!(remux.status(), StatusCode::OK);

    // 3. Immutable copy VOD.
    let (st, copy) = call(
        &app,
        post(
            &format!("/api/v1/files/{}/hls/sessions", s.file),
            Some(&admin),
            json!({ "playback_id": "pb-copy", "copy": true }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{copy}");
    // This fixture runtime has no delegated native root, so each finite
    // producer's peak is unknown and producers run one at a time (the
    // intended policy). Read the copy through to its end, as a player that
    // buffered it would, so its producer completes before the encoded start;
    // the copy session itself stays live.
    let copy_session = copy["session_id"].as_str().expect("copy session");
    let (status, playlist) = body_of(
        &app,
        get_q(&format!("/api/v1/hls/{copy_session}/index.m3u8")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let playlist = String::from_utf8(playlist).expect("copy playlist utf8");
    for segment in playlist
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let (status, _) = body_of(
            &app,
            get_q(&format!("/api/v1/hls/{copy_session}/{segment}")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{segment}");
    }
    if let Some(runtime) = runtime
        .as_ref()
        .map(crate::test_runtime::RealRuntime::handle)
    {
        tokio::time::timeout(Duration::from_secs(30), async {
            while runtime
                .accounting()
                .is_ok_and(|accounting| accounting.unknown_peak_producers != 0)
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the completed copy producer leaves the node");
    }

    // 4. Immutable encoded VOD.
    let (st, tx) = call(
        &app,
        post(
            &format!("/api/v1/files/{}/hls/sessions", s.file),
            Some(&admin),
            json!({ "playback_id": "pb-transcode", "height": 720 }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{tx}");
    assert_eq!(tx["vod"], true, "{tx}");
    assert_eq!(tx["height"], 720, "{tx}");

    let rows = settled_deliveries(&app, &admin, 4).await;
    let mut methods: Vec<&str> = rows
        .iter()
        .map(|r| r["method"].as_str().unwrap_or("?"))
        .collect();
    methods.sort_unstable();
    assert_eq!(
        methods,
        ["direct", "hls-copy", "remux", "transcode"],
        "four viable routes, four names: {rows:?}"
    );
    for row in &rows {
        assert_eq!(row["user"], "paul", "{row}");
        assert_eq!(row["title"], "The Target", "{row}");
        assert_eq!(row["file_id"], s.file, "{row}");
    }
    // Both immutable VOD deliveries are sessions. Direct and progressive remux keep
    // their existing non-session accounting.
    let with_session = rows.iter().filter(|r| !r["session_id"].is_null()).count();
    assert_eq!(with_session, 2, "{rows:?}");
    let (_, page) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    let sessions = page["sessions"].as_array().expect("sessions");
    assert_eq!(
        sessions.len(),
        2,
        "both immutable VOD sessions are live: {page}"
    );
    assert!(
        sessions[0].get("encoder").is_some() && sessions[0].get("user_name").is_some(),
        "and unchanged in shape: {page}"
    );

    // Each row ends the way its delivery does. VOD when it is stopped...
    for body in [&copy, &tx] {
        let id = body["session_id"].as_str().expect("session id");
        assert!(state.transcode.stop_session(id, "test").await);
    }
    // ...the remux when its body is dropped, which is the same moment
    // `kill_on_drop` takes its ffmpeg down...
    drop(remux);
    // ...and the direct play only when it goes quiet, because nothing
    // about it ever ends.
    state.direct_plays.backdate(crate::delivery::IDLE_TIMEOUT);

    let (_, page) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    assert!(
        page["deliveries"].as_array().expect("array").is_empty(),
        "everything went with the thing that was delivering it: {page}"
    );
}

#[tokio::test]
async fn marking_a_show_watched_reaches_its_episodes() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;

    // A show has no watch state of its own, so the detail response carries
    // a rollup instead — without it a client has nothing to label a
    // mark-watched control from, since the response only reaches as far as
    // the seasons and those are empty too.
    let (st, show) = call(
        &app,
        get(&format!("/api/v1/items/{}", s.show), Some(&admin)),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(show["item"]["rollup"]["leaves"], 1);
    assert_eq!(show["item"]["rollup"]["watched"], 0);
    assert!(show["item"]["watch"].is_null(), "a show is not watchable");

    // The grid asks the same question the detail page does — a library
    // filtered by "Watched" has to classify the show card itself — so the
    // list carries the same rollup, batched for the whole page.
    let (_, page) = call(
        &app,
        get(&format!("/api/v1/libraries/{}/items", s.lib), Some(&admin)),
    )
    .await;
    let row = page["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|i| i["id"] == s.show)
        .expect("the show is on the page")
        .clone();
    assert_eq!(row["rollup"]["leaves"], 1);
    assert_eq!(row["rollup"]["watched"], 0);
    let movie_row = page["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|i| i["id"] == s.movie)
        .expect("the movie is on the page")
        .clone();
    assert!(
        movie_row["rollup"].is_null(),
        "a leaf still answers with its own watch row, not a rollup"
    );

    // Marking the show marks the episode underneath it.
    let (st, r) = call(
        &app,
        post(
            &format!("/api/v1/items/{}/scrobble", s.show),
            Some(&admin),
            json!({}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r["updated"], 1);
    let (_, ep) = call(&app, get(&format!("/api/v1/items/{}", s.ep), Some(&admin))).await;
    assert_eq!(ep["item"]["watch"]["watched"], true);
    let (_, show) = call(
        &app,
        get(&format!("/api/v1/items/{}", s.show), Some(&admin)),
    )
    .await;
    assert_eq!(show["item"]["rollup"]["watched"], 1);

    // A second click is honest about having done nothing.
    let (_, r) = call(
        &app,
        post(
            &format!("/api/v1/items/{}/scrobble", s.show),
            Some(&admin),
            json!({}),
        ),
    )
    .await;
    assert_eq!(r["updated"], 0);

    // And unscrobble walks the same tree back.
    let (st, r) = call(
        &app,
        post(
            &format!("/api/v1/items/{}/unscrobble", s.show),
            Some(&admin),
            json!({}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r["updated"], 1);
    let (_, ep) = call(&app, get(&format!("/api/v1/items/{}", s.ep), Some(&admin))).await;
    assert_eq!(ep["item"]["watch"]["watched"], false);

    // A movie carries no rollup — it has a `watch` row of its own, and the
    // client picks its control off that.
    let (_, movie) = call(
        &app,
        get(&format!("/api/v1/items/{}", s.movie), Some(&admin)),
    )
    .await;
    assert!(movie["item"]["rollup"].is_null());
}

#[tokio::test]
async fn plex_facade_serves_seeded_content() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;
    let tok = |uri: String| {
        Request::builder()
            .uri(uri)
            .header("x-plex-token", &admin)
            .body(Body::empty())
            .expect("req")
    };
    for uri in [
        "/identity".to_string(),
        "/library".to_string(),
        "/library/sections".to_string(),
        format!("/library/sections/{}/all", s.lib),
        format!("/library/metadata/{}", s.movie),
        format!("/library/metadata/{}", s.show),
        format!("/library/metadata/{}/children", s.show),
        "/search?query=Heat".to_string(),
    ] {
        let status = app
            .clone()
            .oneshot(tok(uri.clone()))
            .await
            .expect("r")
            .status();
        assert!(status.is_success(), "plex GET {uri} -> {status}");
    }
}

/// A GET whose auth rides in the query string (`?token=`), as `<video>`,
/// `<img>`, and `<track>` elements must.
fn get_q(uri: &str) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .body(Body::empty())
        .expect("req")
}

async fn status_of(app: &Router, req: Request<Body>) -> StatusCode {
    app.clone().oneshot(req).await.expect("resp").status()
}

async fn body_of(app: &Router, req: Request<Body>) -> (StatusCode, Vec<u8>) {
    let resp = app.clone().oneshot(req).await.expect("resp");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    (status, bytes.to_vec())
}

fn write_real_av_fixture(path: &std::path::Path, seconds: u32) {
    let duration = seconds.to_string();
    let video = format!("color=c=black:s=64x64:r=10:d={seconds}");
    let made = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            &video,
            "-f",
            "lavfi",
            "-i",
            "anullsrc=channel_layout=stereo:sample_rate=48000",
            "-t",
            &duration,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "20",
            "-c:a",
            "aac",
        ])
        .arg(path)
        .output()
        .expect("spawn ffmpeg");
    assert!(
        made.status.success(),
        "A/V fixture encode failed: {}",
        String::from_utf8_lossy(&made.stderr)
    );
}

/// Replace `seed_content`'s placeholder with a real, duration-matched
/// source and persist the fragment index that the VOD-only session route
/// requires. Router tests that are about the session wire should exercise
/// an eligible title, not accidentally assert the old live fallback.
async fn prepare_vod_copy_fixture(state: &AppState, file_id: i64, seconds: u32) {
    use plurx_core::domain::ProbeResult;

    let file = state
        .store
        .get_file(file_id)
        .await
        .expect("file read")
        .expect("file");
    write_real_av_fixture(&file.path, seconds);
    let held = std::fs::File::open(&file.path).expect("held fixture source");
    let raw_json = crate::ffmpeg::held_source_probe_json(
        &held,
        crate::process_control::ChildWork::background("test fixture probe"),
    )
    .await
    .expect("exact fixture probe");
    let metadata = std::fs::metadata(&file.path).expect("fixture metadata");
    let size = i64::try_from(metadata.len()).expect("fixture size");
    let mtime = metadata
        .modified()
        .expect("fixture mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("fixture after Unix epoch")
        .as_secs() as i64;
    let refreshed = state
        .store
        .upsert_file(
            file.item_id,
            &file.path.to_string_lossy(),
            size,
            mtime,
            &ProbeResult {
                duration_ms: Some(i64::from(seconds) * 1_000),
                container: file.container.clone(),
                video_codec: file.video_codec.clone(),
                video_profile: file.video_profile.clone(),
                width: file.width,
                height: file.height,
                bit_depth: file.bit_depth,
                hdr: file.hdr.clone(),
                hdr_format: file.hdr_format.clone(),
                bitrate: file.bitrate,
                audio_streams: file.audio_streams.clone(),
                subtitle_streams: file.subtitle_streams.clone(),
                raw_json: Some(raw_json),
                ..Default::default()
            },
        )
        .await
        .expect("refresh fixture probe");
    assert_eq!(refreshed, file_id, "fixture keeps its file identity");
    store_current_fragment_index(state, file_id).await;
}

async fn store_current_fragment_index(state: &AppState, file_id: i64) {
    let file = state
        .store
        .get_file(file_id)
        .await
        .expect("file read")
        .expect("file");
    let probe_json = state
        .store
        .get_file_probe_json(file_id)
        .await
        .expect("probe read");
    let video = plurx_core::transcode::CopyVideoOptions::from_probe(
        &file,
        probe_json.as_deref(),
        state.transcode.dv_strippable(),
        false,
    );
    let outcome = crate::fragindex::build(
        &file,
        video,
        state.transcode.runtime_cache_dir(),
        std::time::Duration::from_secs(120),
    )
    .await;
    let crate::fragindex::IndexOutcome::Built(index) = outcome else {
        panic!("the router fixture must build a fragment index: {outcome:?}");
    };
    state
        .store
        .put_fragment_index(file_id, &index)
        .await
        .expect("store fixture fragment index");
}

/// The §3.3 contract: the first request extracts and files the VTT under
/// the source's fingerprint; the second is served from that file without
/// ffmpeg reading the source again — proven by editing the cached entry
/// and getting the edit back.
#[tokio::test]
async fn subtitle_extraction_is_cached_by_source_identity() {
    crate::transcode::require_ffmpeg();
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};

    let (app, state) = test_state();
    let admin = setup_admin(&app).await;

    // A real MKV with a real SRT track, so extraction actually runs.
    let dir = crate::test_temp_path(format!("plurx-subs-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("dir");
    let srt = dir.join("s.srt");
    std::fs::write(&srt, "1\n00:00:00,000 --> 00:00:01,000\nhello plurx\n\n").expect("srt");
    let mkv = dir.join("subbed.mkv");
    let made = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x64:r=10:d=1",
            "-i",
        ])
        .arg(&srt)
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-c:s", "srt"])
        .arg(&mkv)
        .output()
        .expect("spawn ffmpeg");
    assert!(
        made.status.success(),
        "fixture mux failed: {}",
        String::from_utf8_lossy(&made.stderr)
    );

    let lib = state
        .store
        .create_library(&NewLibrary {
            name: "Subbed".into(),
            kind: LibraryKind::Movies,
            paths: vec![std::path::PathBuf::from("/media")],
            anime: false,
        })
        .await
        .expect("lib");
    let movie = state
        .store
        .insert_item(&NewItem {
            library_id: lib.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Subbed".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("movie");
    let probe = ProbeResult {
        duration_ms: Some(1_000),
        container: Some("mkv".into()),
        video_codec: Some("h264".into()),
        subtitle_streams: vec![plurx_core::domain::SubtitleStream {
            index: 0,
            codec: "subrip".into(),
            language: Some("eng".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    let file = state
        .store
        .upsert_file(movie, &mkv.to_string_lossy(), 4242, 7, &probe)
        .await
        .expect("file");

    // The player is waiting on this extraction, so it starts at the
    // realtime class (plan P-02 §3.2.2, review of #518 finding 1).
    let viewer = super::stream::SUBTITLE_TRACK_FOR_A_VIEWER;
    assert_eq!(viewer.class, crate::process_control::ChildClass::Realtime);
    let realtime_before = crate::process_control::priority::spawns_of(viewer);
    let (status, body) = body_of(
        &app,
        get_q(&format!("/api/v1/files/{file}/subs/0.vtt?token={admin}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("WEBVTT"), "{text}");
    assert!(text.contains("hello plurx"), "{text}");
    assert!(
        crate::process_control::priority::spawns_of(viewer) > realtime_before,
        "the /subs extraction a viewer waits on must start at the realtime class"
    );

    // Exactly one entry, keyed by (file, stream, size, mtime).
    let cached = state.subs_dir.join(format!("f{file}-s0-4242-7.vtt"));
    assert!(
        tokio::fs::metadata(&cached).await.is_ok(),
        "the extraction must be filed under the source's fingerprint"
    );

    // Edit the cached entry; a second request returns the edit — which it
    // can only do by serving the cache instead of re-reading the source.
    tokio::fs::write(&cached, "WEBVTT\n\ncache-proof\n")
        .await
        .expect("edit cache");
    let (status, body) = body_of(
        &app,
        get_q(&format!("/api/v1/files/{file}/subs/0?token={admin}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        String::from_utf8_lossy(&body).contains("cache-proof"),
        "the second request must come from the cache"
    );

    // A replaced source is a different fingerprint: not served the stale
    // entry.
    let refreshed = state
        .store
        .upsert_file(movie, &mkv.to_string_lossy(), 4242, 8, &probe)
        .await
        .expect("refreshed");
    assert_eq!(refreshed, file, "same row, new mtime");
    let (status, body) = body_of(
        &app,
        get_q(&format!("/api/v1/files/{file}/subs/0?token={admin}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        String::from_utf8_lossy(&body).contains("hello plurx"),
        "a changed fingerprint must re-extract, not serve the stale entry"
    );
}

#[tokio::test]
async fn stream_delivery_paths() {
    crate::transcode::require_ffmpeg();
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;

    // Remux to fragmented MP4 (ffmpeg fails on the placeholder bytes, but the
    // handler + remux pipeline run and return a 200 streaming body).
    assert_eq!(
        status_of(
            &app,
            get_q(&format!(
                "/api/v1/files/{}/stream.mp4?token={admin}",
                s.file
            )),
        )
        .await,
        StatusCode::OK
    );
    // Force an audio transcode (source aac not in the reported codec set).
    assert_eq!(
        status_of(
            &app,
            get_q(&format!(
                "/api/v1/files/{}/stream.mp4?token={admin}&acodec=opus&vcodec=h264&container=mp4",
                s.file
            )),
        )
        .await,
        StatusCode::OK
    );
    // Subtitle extraction: the text track exists in metadata but not in the
    // placeholder file, so ffmpeg fails → 500; an out-of-range index → 404.
    assert_eq!(
        status_of(
            &app,
            get_q(&format!("/api/v1/files/{}/subs/0?token={admin}", s.file)),
        )
        .await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        status_of(
            &app,
            get_q(&format!("/api/v1/files/{}/subs/99?token={admin}", s.file)),
        )
        .await,
        StatusCode::NOT_FOUND
    );
    // Direct-play a missing file id → 404.
    assert_eq!(
        status_of(&app, get("/api/v1/files/424242/direct", Some(&admin))).await,
        StatusCode::NOT_FOUND
    );

    // A file whose path isn't on disk → decision refuses with 409 Conflict.
    use plurx_core::domain::{ItemKind, NewItem, ProbeResult};
    let ghost_item = state
        .store
        .insert_item(&NewItem {
            library_id: s.lib,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Ghost".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let ghost_file = state
        .store
        .upsert_file(
            ghost_item,
            "/definitely/not/here.mp4",
            1,
            1,
            &ProbeResult {
                duration_ms: Some(1000),
                container: Some("mp4".into()),
                video_codec: Some("h264".into()),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    assert_eq!(
        status_of(
            &app,
            get(
                &format!("/api/v1/files/{ghost_file}/decision"),
                Some(&admin)
            ),
        )
        .await,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn hls_http_endpoints() {
    crate::transcode::require_ffmpeg();
    let (app, state, _runtime) = test_state_with_runtime().await;
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;
    // Every compatibility shape in this test must stay on immutable VOD.
    state
        .store
        .put_setting(plurx_core::store::keys::VOD_LIVE_RECOVERY, "0")
        .await
        .expect("pin the refusal policy this test is about");
    prepare_vod_copy_fixture(&state, s.file, 16).await;

    // Unknown session → 404 for both playlist and segment.
    assert_eq!(
        status_of(&app, get_q("/api/v1/hls/nosuchsession/index.m3u8")).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status_of(&app, get_q("/api/v1/hls/nosuchsession/master.m3u8")).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status_of(&app, get_q("/api/v1/hls/nosuchsession/seg00000.m4s")).await,
        StatusCode::NOT_FOUND
    );

    // The query-shaped compatibility route creates the same immutable
    // encoded presentation as the JSON route.
    let (st, old_start) = call(
        &app,
        get_q(&format!("/api/v1/files/{}/hls/start?token={admin}", s.file)),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{old_start}");
    assert_eq!(old_start["vod"], true, "{old_start}");
    let old_session = old_start["session_id"].as_str().expect("session id");

    // A client that explicitly names the removed presentation gets a
    // terminal typed answer; omission below means VOD.
    let (st, live) = call(
        &app,
        post(
            &format!("/api/v1/files/{}/hls/sessions", s.file),
            Some(&admin),
            json!({
                "playback_id": "legacy-live-client",
                "copy": true,
                "presentation": "live"
            }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::GONE, "{live}");
    assert_eq!(live["code"], "live_presentation_removed", "{live}");

    // An eligible copy request creates the immutable VOD presentation.
    // Apple may still wrap that fixed child playlist in a native-subtitle
    // master; every child is authenticated by the session capability.
    let (st, native) = call(
        &app,
        post(
            &format!("/api/v1/files/{}/hls/sessions", s.file),
            Some(&admin),
            json!({
                "playback_id": "apple-native-subs",
                "request_id": "native-subs-attempt",
                "start": 10.5,
                "copy": true,
                "native_subtitles": true,
                "subtitle": 0
            }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{native}");
    assert_eq!(native["vod"], true, "{native}");
    assert_eq!(native["start_seconds"], 0.0, "{native}");
    assert_eq!(native["media_origin_ms"], 0, "{native}");
    assert_eq!(native["delivered_dynamic_range"], "sdr", "{native}");
    let session = native["session_id"].as_str().expect("session");
    let expected_playlist = format!("/api/v1/hls/{session}/master.m3u8?subtitle=0");
    assert_eq!(
        native["playlist_url"].as_str(),
        Some(expected_playlist.as_str())
    );

    let (status, master) = body_of(
        &app,
        get_q(&format!("/api/v1/hls/{session}/master.m3u8?subtitle=0")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let master = String::from_utf8(master).expect("master utf8");
    assert!(master.contains("TYPE=SUBTITLES"), "{master}");
    assert!(master.contains("LANGUAGE=\"en\",DEFAULT=YES"), "{master}");
    assert!(master.contains("subs/0/index.m3u8"), "{master}");

    let (status, video) = body_of(&app, get_q(&format!("/api/v1/hls/{session}/index.m3u8"))).await;
    assert_eq!(status, StatusCode::OK);
    let video = String::from_utf8(video).expect("video playlist utf8");
    assert!(video.contains("#EXT-X-PLAYLIST-TYPE:VOD"), "{video}");
    assert!(video.contains("#EXT-X-ENDLIST"), "{video}");
    assert!(video.contains("seg00000.m4s"), "{video}");

    let (status, subtitle_playlist) = body_of(
        &app,
        get_q(&format!("/api/v1/hls/{session}/subs/0/index.m3u8")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let subtitle_playlist = String::from_utf8(subtitle_playlist).expect("playlist utf8");
    assert!(
        subtitle_playlist.contains("#EXT-X-PLAYLIST-TYPE:VOD"),
        "{subtitle_playlist}"
    );
    assert!(
        subtitle_playlist.contains("seg00000.vtt"),
        "{subtitle_playlist}"
    );
    assert!(subtitle_playlist.contains("#EXT-X-ENDLIST"));

    // The old file-id route remains bearer protected; only URLs rooted in
    // the VOD session capability are headerless.
    assert_eq!(
        status_of(&app, get_q(&format!("/api/v1/files/{}/subs/0", s.file))).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status_of(
            &app,
            get_q("/api/v1/hls/not-the-capability/subs/0/index.m3u8")
        )
        .await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status_of(
            &app,
            get_q(&format!("/api/v1/hls/{session}/subs/0/not-a-segment.vtt"))
        )
        .await,
        StatusCode::NOT_FOUND
    );

    assert_eq!(
        status_of(
            &app,
            delete(&format!("/api/v1/hls/{session}"), Some(&admin))
        )
        .await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        status_of(
            &app,
            delete(&format!("/api/v1/hls/{old_session}"), Some(&admin))
        )
        .await,
        StatusCode::NO_CONTENT
    );
}

/// D2 item 3(b): a re-post of a start whose owner (on this or any other
/// ingress) still holds the durable request claim joins that claim. It waits
/// for the owner's activation within its own allowance and answers
/// `startup_timeout` with `Retry-After` when that ends first — leaving the
/// claim, and so the one owner, in place — instead of the old
/// `media_session_starting` dead end no client retried; and when the owner
/// lets go, the waiting re-post becomes the owner and starts the session.
#[tokio::test]
async fn a_retry_of_a_start_still_in_flight_joins_its_claim() {
    use plurx_core::domain::MediaSessionRequestClaim;
    crate::transcode::require_ffmpeg();
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;
    state
        .store
        .put_setting(plurx_core::store::keys::VOD_LIVE_RECOVERY, "0")
        .await
        .expect("stay on immutable VOD");
    prepare_vod_copy_fixture(&state, s.file, 16).await;
    let create = |request_id: &str, remaining_ms: u64| {
        let mut request = post(
            &format!("/api/v1/files/{}/hls/sessions", s.file),
            Some(&admin),
            json!({"playback_id": "d2-join", "request_id": request_id, "copy": true}),
        );
        request.headers_mut().insert(
            "x-plurx-startup-remaining-ms",
            remaining_ms.to_string().parse().expect("header"),
        );
        request
    };
    let (status, first) = call(&app, create("d2-first", 10_000)).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let route = state
        .store
        .media_session_route(first["session_id"].as_str().expect("session"))
        .await
        .expect("route read")
        .expect("route");
    let principal = route.principal.clone();
    let claim = |incarnation: String| {
        let state = state.clone();
        let principal = principal.clone();
        let fingerprint = route.request_fingerprint.clone();
        async move {
            let now = crate::media_sessions::unix_ms();
            state
                .store
                .claim_media_session_request(
                    &principal,
                    "d2-joined",
                    &fingerprint,
                    "d2-join",
                    &incarnation,
                    now,
                    now + 60_000,
                )
                .await
                .expect("claim")
        }
    };
    // An owner elsewhere holds the request and has not activated yet.
    let owner = uuid::Uuid::new_v4().to_string();
    assert!(matches!(
        claim(owner.clone()).await,
        MediaSessionRequestClaim::Acquired { .. }
    ));

    let started = std::time::Instant::now();
    let response = app
        .clone()
        .oneshot(create("d2-joined", 1_500))
        .await
        .expect("response");
    let waited = started.elapsed();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response
            .headers()
            .get(axum::http::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok()),
        Some("1")
    );
    let body: Value = serde_json::from_slice(
        &response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes(),
    )
    .expect("json");
    assert_eq!(body["code"], "startup_timeout", "{body}");
    assert!(
        waited >= std::time::Duration::from_millis(1_000),
        "the retry waited on the claim for its allowance, not answered at once: {waited:?}"
    );
    assert!(
        matches!(
            claim(uuid::Uuid::new_v4().to_string()).await,
            MediaSessionRequestClaim::InFlight { incarnation_id, .. } if incarnation_id == owner
        ),
        "the joiner left the owner's claim in place"
    );

    // The owner lets go while a re-post is waiting: that re-post becomes the
    // owner and starts the session itself.
    let joined = tokio::spawn({
        let app = app.clone();
        let request = create("d2-joined", 8_000);
        async move { call(&app, request).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(state
        .store
        .fail_media_session_request(
            &principal,
            "d2-joined",
            &owner,
            crate::media_sessions::unix_ms()
        )
        .await
        .expect("owner lets go"));
    let (status, joined) = joined.await.expect("joined create");
    assert_eq!(status, StatusCode::OK, "{joined}");
    assert!(joined["session_id"].as_str().is_some(), "{joined}");
}

#[tokio::test]
async fn unindexed_copy_uses_live_recovery_when_enabled() {
    crate::transcode::require_ffmpeg();
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    prepare_vod_copy_fixture(&state, seeded.file, 16).await;
    let source_item = state
        .store
        .get_file(seeded.file)
        .await
        .expect("read prepared file")
        .expect("prepared file")
        .item_id;
    let (_, indexed_detail) = call(
        &app,
        get(&format!("/api/v1/items/{source_item}"), Some(&admin)),
    )
    .await;
    assert_eq!(indexed_detail["files"][0]["vod_index_status"], "indexed");
    assert!(
        state
            .store
            .forget_fragment_index(seeded.file)
            .await
            .expect("remove fixture index"),
        "the setup must leave a real but unindexed source"
    );
    let (_, pending_detail) = call(
        &app,
        get(&format!("/api/v1/items/{source_item}"), Some(&admin)),
    )
    .await;
    assert_eq!(pending_detail["files"][0]["vod_index_status"], "pending");
    let (_, decision) = call(
        &app,
        get(
            &format!("/api/v1/files/{}/decision", seeded.file),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(decision["vod_indexed"], false, "{decision}");
    state
        .store
        .put_setting(plurx_core::store::keys::VOD_LIVE_RECOVERY, "1")
        .await
        .expect("enable recovery");

    let (status, started) = call(
        &app,
        post(
            &format!("/api/v1/files/{}/hls/sessions", seeded.file),
            Some(&admin),
            json!({
                "playback_id": "unindexed-live-recovery",
                "request_id": "unindexed-live-recovery-attempt",
                "copy": true
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["vod"], false, "{started}");

    let (_, activity) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    assert_eq!(
        activity["deliveries"][0]["presentation"], "live-recovery",
        "{activity}"
    );
}

/// S-05: an HEVC copy whose source has no parameter-set proof is
/// something only VOD cannot build — the VOD copy deletes in-band
/// parameter sets and needs the proof that doing so is safe, while the
/// rolling copy keeps them. Under the shipped default the start falls
/// back to the retained engine instead of answering
/// `hevc_configuration_unverified` and failing playback.
#[tokio::test]
async fn unproven_hevc_copy_uses_live_recovery() {
    use plurx_core::domain::ProbeResult;

    crate::transcode::require_ffmpeg();
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let seeded = seed_content(&state).await;
    let file = state
        .store
        .get_file(seeded.file)
        .await
        .expect("file read")
        .expect("file");
    std::fs::copy(plurx_core::testfixtures::source("closed-gop"), &file.path)
        .expect("real HEVC source");
    let held = std::fs::File::open(&file.path).expect("held fixture source");
    let raw_json = crate::ffmpeg::held_source_probe_json(
        &held,
        crate::process_control::ChildWork::background("test fixture probe"),
    )
    .await
    .expect("exact fixture probe");
    let metadata = std::fs::metadata(&file.path).expect("fixture metadata");
    let mtime = metadata
        .modified()
        .expect("fixture mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("fixture after Unix epoch")
        .as_secs() as i64;
    state
        .store
        .upsert_file(
            file.item_id,
            &file.path.to_string_lossy(),
            i64::try_from(metadata.len()).expect("fixture size"),
            mtime,
            &ProbeResult {
                duration_ms: Some(12_000),
                container: Some("matroska".into()),
                video_codec: Some("hevc".into()),
                video_profile: Some("Main".into()),
                width: Some(640),
                height: Some(360),
                bit_depth: Some(8),
                bitrate: file.bitrate,
                audio_streams: file.audio_streams.clone(),
                subtitle_streams: file.subtitle_streams.clone(),
                raw_json: Some(raw_json),
                ..Default::default()
            },
        )
        .await
        .expect("refresh fixture probe");
    assert!(
        state
            .store
            .get_setting(plurx_core::store::keys::VOD_LIVE_RECOVERY)
            .await
            .expect("setting read")
            .is_none(),
        "this asserts the shipped default"
    );

    let (status, started) =
        start_recovery_copy(&app, &admin, seeded.file, "unproven-hevc-live-recovery").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a missing HEVC proof must not fail playback: {started}"
    );
    assert_eq!(started["vod"], false, "{started}");

    let (_, activity) = call(&app, get("/api/v1/activity/detail", Some(&admin))).await;
    assert_eq!(
        activity["deliveries"][0]["presentation"], "live-recovery",
        "{activity}"
    );
    // Do not leave a copy running in this CPU-sensitive binary.
    state
        .transcode
        .stop_session(started["session_id"].as_str().expect("session id"), "test")
        .await;
}

/// A file whose subtitle list can express every native-subtitle refusal:
/// an English SRT that converts cleanly, an Italian SRT flagged as the
/// *container* default (the track route-level Off must never resurrect),
/// a PGS bitmap and a styled ASS track — neither of which can become a
/// WebVTT rendition. `seed_content` deliberately keeps one English SRT and
/// other tests pin that shape, so this stands up its own library, and its
/// own real (if tiny) clip, because the session routes need a source
/// ffmpeg can actually open.
///
/// The clip carries no subtitle data — nothing here extracts cues, it all
/// stops at validation — so the tracks live in the probe only.
async fn seed_mixed_subtitles(state: &AppState, hdr: Option<&str>) -> i64 {
    use plurx_core::domain::{
        AudioStream, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult, SubtitleStream,
    };

    let lib = state
        .store
        .create_library(&NewLibrary {
            name: "Mixed subs".into(),
            kind: LibraryKind::Movies,
            paths: vec![std::path::PathBuf::from("/media")],
            anime: false,
        })
        .await
        .expect("lib");
    let movie = state
        .store
        .insert_item(&NewItem {
            library_id: lib.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Il Sorpasso".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("movie");

    let dir = crate::test_temp_path(format!("plurx-mixedsubs-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("mixed.mp4");
    let made = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x64:r=10:d=8",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=channel_layout=stereo:sample_rate=48000",
            "-t",
            "8",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "20",
            "-c:a",
            "aac",
        ])
        .arg(&path)
        .output()
        .expect("spawn ffmpeg");
    assert!(
        made.status.success(),
        "mixed-subtitle fixture encode failed: {}",
        String::from_utf8_lossy(&made.stderr)
    );

    let probe = ProbeResult {
        duration_ms: Some(8_000),
        container: Some("mp4".into()),
        video_codec: Some("h264".into()),
        width: Some(64),
        height: Some(64),
        bit_depth: Some(if hdr.is_some() { 10 } else { 8 }),
        hdr: hdr.map(str::to_owned),
        hdr_format: hdr.map(str::to_owned),
        bitrate: Some(400_000),
        audio_streams: vec![AudioStream {
            index: 0,
            codec: "aac".into(),
            channels: Some(2),
            language: Some("eng".into()),
            default: true,
            ..Default::default()
        }],
        subtitle_streams: vec![
            SubtitleStream {
                index: 0,
                codec: "subrip".into(),
                language: Some("eng".into()),
                ..Default::default()
            },
            // The container's own default, in a language nobody asked
            // for. §3.3: never a fallback.
            SubtitleStream {
                index: 1,
                codec: "subrip".into(),
                language: Some("ita".into()),
                default: true,
                ..Default::default()
            },
            SubtitleStream {
                index: 2,
                codec: "hdmv_pgs_subtitle".into(),
                language: Some("eng".into()),
                ..Default::default()
            },
            SubtitleStream {
                index: 3,
                codec: "ass".into(),
                language: Some("eng".into()),
                title: Some("Signs & Songs".into()),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    state
        .store
        .upsert_file(movie, &path.to_string_lossy(), 8_888, 3, &probe)
        .await
        .expect("file")
}

/// A native selection the server cannot serve must die at `create`, before
/// an encoder exists — the handoff's "server validation still rejects"
/// claim, which nothing tested. Two refusals are owed: an index off the end
/// of the decision's subtitle list, and an index naming a track whose
/// pixels (PGS) or styling (ASS) cannot survive conversion to WebVTT. The
/// error text is asserted too, because a 400 for the wrong reason (a
/// malformed body, say) would otherwise pass this test.
#[tokio::test]
async fn hls_create_rejects_native_subtitle_indices_it_cannot_serve() {
    crate::transcode::require_ffmpeg();
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let file = seed_mixed_subtitles(&state, None).await;
    store_current_fragment_index(&state, file).await;

    for (index, why) in [
        (9_i64, "unknown native subtitle track"),
        (2, "the selected subtitle requires burn-in"),
        (3, "the selected subtitle requires burn-in"),
    ] {
        let (status, body) = call(
            &app,
            post(
                &format!("/api/v1/files/{file}/hls/sessions"),
                Some(&admin),
                json!({
                    "playback_id": "native-validation",
                    "copy": true,
                    "native_subtitles": true,
                    "subtitle": index
                }),
            ),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "native subtitle {index} cannot become a WebVTT rendition and \
                 must be refused before an encoder is spawned: {body}"
        );
        assert_eq!(
            body["error"].as_str(),
            Some(why),
            "the 400 for native subtitle {index} must say why it was \
                 refused, or the client cannot tell a bad index from a bad \
                 request: {body}"
        );
    }

    // The control: the same VOD request with a convertible track is
    // accepted, so the refusals above are about the subtitle index and
    // nothing else.
    let (status, body) = call(
        &app,
        post(
            &format!("/api/v1/files/{file}/hls/sessions"),
            Some(&admin),
            json!({
                "playback_id": "native-validation",
                "copy": true,
                "native_subtitles": true,
                "subtitle": 0
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a text track that converts must still be accepted: {body}"
    );
}

/// A pre-guard client can ask the server to burn a bitmap track without
/// saying what video delivery it is replacing. The server must not treat
/// that missing context as permission to turn a known HDR source into
/// H.264 SDR. The refusal happens before playback accounting or ffmpeg.
#[tokio::test]
async fn hls_create_refuses_hdr_downgrades_and_preserves_an_existing_sdr_plan() {
    crate::transcode::require_ffmpeg();
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    // This test asserts the typed VOD refusal, so it says which policy
    // it is under. The shipped default is the other one: an absent
    // `playback.vod_live_recovery` falls back to the retained live engine.
    // The two used to be decided by `cfg(test)`, which is how every
    // refusal regression here came to describe a policy production never
    // runs.
    state
        .store
        .put_setting(plurx_core::store::keys::VOD_LIVE_RECOVERY, "0")
        .await
        .expect("pin the refusal policy this test is about");
    let file = seed_mixed_subtitles(&state, Some("hdr10")).await;

    let (status, preflight) = call(
            &app,
            get(
                &format!(
                    "/api/v1/files/{file}/decision?vcodec=h264&acodec=aac&container=mp4&hdr=1&subtitle=2"
                ),
                Some(&admin),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{preflight}");
    assert_eq!(preflight["method"], "direct_play", "{preflight}");
    assert_eq!(
        preflight["selection"]["subtitle_requires_burn_in"], true,
        "{preflight}"
    );
    assert_eq!(
        preflight["selection"]["subtitle_burn_in_blocked_by_hdr"], true,
        "selection preflight must preserve the established HDR refusal: {preflight}"
    );
    assert_eq!(preflight["reasons"], json!([]), "{preflight}");

    // The HDR delivery: a copy of the source, which is what the preflight
    // above says this client is getting. There is no encode to burn into,
    // so keeping the grade and honouring the request are exclusive.
    let (status, body) = call(
        &app,
        post(
            &format!("/api/v1/files/{file}/hls/sessions"),
            Some(&admin),
            json!({
                "playback_id": "old-client-hdr-burn",
                "subtitle_burn": 2,
                "copy": true,
                "preserve_dolby_vision": true
            }),
        ),
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "hdr_subtitle_burn_refused");
    assert_eq!(
        body["error"],
        "That subtitle requires an SDR burn-in. HDR playback was kept unchanged."
    );

    // The row the old predicate got wrong, and the reason its
    // `method != Transcode` exemption is gone: a client that negotiates
    // the HDR10 rung really is being delivered HDR10, so a burn into it
    // drops the grade and must refuse just as a copy does.
    let (status, negotiated) = call(
        &app,
        post(
            &format!("/api/v1/files/{file}/hls/sessions"),
            Some(&admin),
            json!({
                "playback_id": "hdr10-transcode-burn",
                "height": 2160,
                "subtitle_burn": 2,
                "hdr10": true
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{negotiated}");
    assert_eq!(negotiated["code"], "vod_source_rescan_required");

    // And the population the old guard over-refused: a client asking for
    // a transcode at a height, with no HDR10 negotiated. That body
    // delivers SDR with or without the burn — the transcode spent the
    // grade, not the subtitle — so refusing it took away the viewer's
    // subtitles without giving them back any dynamic range.
    let (status, plain_transcode) = call(
        &app,
        post(
            &format!("/api/v1/files/{file}/hls/sessions"),
            Some(&admin),
            json!({
                "playback_id": "sdr-transcode-burn",
                "height": 64,
                "subtitle_burn": 2
            }),
        ),
    )
    .await;
    assert_ne!(
            plain_transcode["code"], "hdr_subtitle_burn_refused",
            "a transcode that was never going to deliver HDR loses none to a burn:              {status} {plain_transcode}"
        );

    // TCL 9445X / Bad Boys for Life's route: the display advertises
    // `hdr=0`, so the decision may still select an SDR transcode before
    // considering its forced PGS track. This synthetic fixture carries
    // structured PGS facts but no exact raw probe. Session creation must
    // preserve the SDR plan while refusing the unattested source; it must
    // not revive live HLS or misreport the refusal as an HDR downgrade.
    let (status, sdr_preflight) = call(
            &app,
            get(
                &format!(
                    "/api/v1/files/{file}/decision?vcodec=h264&acodec=aac&container=mp4&hdr=0&subtitle=2"
                ),
                Some(&admin),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{sdr_preflight}");
    assert_eq!(sdr_preflight["method"], "transcode", "{sdr_preflight}");
    assert_eq!(
        sdr_preflight["delivered_dynamic_range"], "sdr",
        "{sdr_preflight}"
    );
    assert_eq!(
        sdr_preflight["selection"]["subtitle_burn_in_blocked_by_hdr"], false,
        "{sdr_preflight}"
    );

    // No `subtitle_burn_sdr` on this body, deliberately. The whole point
    // of the one guard is that the session's own grade decides: the web
    // client never sent that acknowledgement, and requiring it is what
    // refused every web burn on an HDR source. Reaching the rescan
    // refusal means this request got *past* the HDR guard.
    let (status, accepted) = call(
        &app,
        post(
            &format!("/api/v1/files/{file}/hls/sessions"),
            Some(&admin),
            json!({
                "playback_id": "tcl-existing-sdr-burn",
                "height": 64,
                "subtitle_burn": 2
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{accepted}");
    assert_eq!(accepted["code"], "vod_source_rescan_required", "{accepted}");

    // And the acknowledgement no longer buys anything in the other
    // direction either: a client that sends `true` on a delivery that
    // really would lose its HDR is still refused. It is logged and
    // ignored, not consulted.
    let (status, still_refused) = call(
        &app,
        post(
            &format!("/api/v1/files/{file}/hls/sessions"),
            Some(&admin),
            json!({
                "playback_id": "old-client-asserting-sdr",
                "height": 64,
                "subtitle_burn": 2,
                "copy": true,
                "preserve_dolby_vision": true,
                "subtitle_burn_sdr": true
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{still_refused}");
    assert_eq!(
        still_refused["code"], "hdr_subtitle_burn_refused",
        "a client's word about the grade is not evidence about the grade: {still_refused}"
    );
}

/// #456's review, findings A and B, reachable once the ride-along fills
/// the store: an HDR copy asking to burn a track the store holds as a
/// real track with no cues is not refused as an HDR downgrade — there is
/// nothing to burn — and it stays the copy it asked for rather than
/// becoming a full re-encode. On this fixture the encoded path answers
/// `vod_source_rescan_required` (it holds and re-probes the source); the
/// copy path does not.
#[tokio::test]
async fn an_hdr_burn_of_a_track_stored_as_empty_is_the_copy_it_asked_for() {
    use plurxd_media::subtitle_source_storage::{
        file_dir, source_stamp, store_root, write_manifest_atomic, Manifest, TrackEntry, TrackKind,
        Verdict, MANIFEST_VERSION,
    };

    crate::transcode::require_ffmpeg();
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    state
        .store
        .put_setting(plurx_core::store::keys::VOD_LIVE_RECOVERY, "0")
        .await
        .expect("pin the refusal policy");
    let file = seed_mixed_subtitles(&state, Some("hdr10")).await;
    let request = || {
        post(
            &format!("/api/v1/files/{file}/hls/sessions"),
            Some(&admin),
            json!({
                "playback_id": "hdr-burn-of-an-empty-track",
                "subtitle_burn": 2,
                "copy": true,
                "preserve_dolby_vision": true
            }),
        )
    };

    let (status, body) = call(&app, request()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(
        body["code"], "hdr_subtitle_burn_refused",
        "without the store's word"
    );

    let row = state
        .store
        .get_file(file)
        .await
        .expect("read")
        .expect("file");
    let dir = file_dir(&store_root(&state.runtime_cache_dir), file);
    std::fs::create_dir_all(&dir).expect("store directory");
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        file_id: file,
        source: source_stamp(&std::fs::metadata(&row.path).expect("source")),
        ordinals: vec![2],
        tracks: vec![TrackEntry {
            ordinal: 2,
            kind: TrackKind::Pgs,
            representations: Vec::new(),
            verdict: Verdict::Empty,
            attempts: 1,
            file: None,
            sha256: None,
        }],
    };
    write_manifest_atomic(&dir, &manifest)
        .await
        .expect("write manifest");
    let (status, body) = call(&app, request()).await;
    assert_ne!(
        body["code"], "hdr_subtitle_burn_refused",
        "an empty track has nothing to burn: {status} {body}"
    );
    assert_ne!(
        body["code"], "vod_source_rescan_required",
        "the copy stays a copy, not an encode: {status} {body}"
    );
}

/// A DVB subtitle is an image, on every native route that reads the
/// classification. Before the shared `SubtitleKind` it was reported as text
/// (`text: true`, `subtitle_route: "sidecar"`), its `.vtt` request reached
/// ffmpeg and came back 500, and it was offered for translation. Beside it, a
/// teletext track no decoder here can read is not offered, and an explicit
/// ask for it is refused plainly.
#[tokio::test]
async fn a_dvb_subtitle_is_an_image_track_on_every_native_route() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;

    let dir = crate::test_temp_path(format!("plurx-dvb-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("Rundschau.2026.DVB.ts");
    std::fs::write(&path, b"placeholder").expect("write");
    let probe = plurx_core::domain::ProbeResult {
        duration_ms: Some(600_000),
        container: Some("mpegts".into()),
        video_codec: Some("h264".into()),
        width: Some(1280),
        height: Some(720),
        bit_depth: Some(8),
        audio_streams: vec![plurx_core::domain::AudioStream {
            index: 0,
            codec: "aac".into(),
            channels: Some(2),
            language: Some("deu".into()),
            default: true,
            ..Default::default()
        }],
        subtitle_streams: vec![
            plurx_core::domain::SubtitleStream {
                index: 0,
                codec: "dvb_subtitle".into(),
                language: Some("deu".into()),
                ..Default::default()
            },
            plurx_core::domain::SubtitleStream {
                index: 1,
                codec: "dvb_teletext".into(),
                language: Some("deu".into()),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let file = state
        .store
        .upsert_file(s.movie, &path.to_string_lossy(), 99, 1, &probe)
        .await
        .expect("file");
    let decision = |subtitle: i64| {
        get(
            &format!(
                "/api/v1/files/{file}/decision?vcodec=h264&acodec=aac&container=mpegts&hdr=0&subtitle={subtitle}"
            ),
            Some(&admin),
        )
    };

    // The track list and the selected route.
    let (status, dvb) = call(&app, decision(0)).await;
    assert_eq!(status, StatusCode::OK, "{dvb}");
    assert_eq!(dvb["subtitles"][0]["text"], false, "{dvb}");
    assert_eq!(dvb["subtitles"][0]["native"], false, "{dvb}");
    assert_eq!(dvb["selection"]["subtitle_route"], "burn", "{dvb}");
    assert_eq!(dvb["selection"]["subtitle_requires_burn_in"], true, "{dvb}");

    let (status, teletext) = call(&app, decision(1)).await;
    assert_eq!(status, StatusCode::OK, "{teletext}");
    let listed = teletext["subtitles"]
        .as_array()
        .expect("subtitles")
        .iter()
        .map(|track| track["index"].as_i64().expect("index"))
        .collect::<Vec<_>>();
    assert_eq!(
        listed,
        vec![0],
        "a track no client can be given is never offered: {teletext}"
    );
    assert_eq!(
        teletext["selection"]["subtitle_route"], "unavailable",
        "{teletext}"
    );
    assert_eq!(
        teletext["selection"]["subtitle_requires_burn_in"], false,
        "nothing can draw it, so no burn is planned: {teletext}"
    );

    // The WebVTT route refuses both by name, before any ffmpeg runs.
    for index in [0, 1] {
        let (status, body) = call_text(
            &app,
            get(
                &format!("/api/v1/files/{file}/subs/{index}.vtt"),
                Some(&admin),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "track {index}: {body}");
    }

    // Neither is an input for the unified text-translation route.
    let (status, body) = call(
        &app,
        post(
            &format!("/api/v1/files/{file}/ai-subtitles"),
            Some(&admin),
            serde_json::json!({
                "request_id": uuid::Uuid::new_v4().to_string(),
                "target": "en",
                "route": "text",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "subtitle_not_text", "{body}");
}

/// The reported defect, end to end: a Blu-ray remux whose English PGS
/// track carries the container's `default` flag, with an English SRT
/// beside it, on an HDR delivery.
///
/// The web client auto-applies whichever track `/decision` marks
/// `default: true`, 400 ms after open. When that was the PGS track the
/// viewer got "That subtitle requires an SDR burn-in. HDR playback was
/// kept unchanged." for a choice nobody made, and the native clients
/// vetoed it silently and showed nothing. So the assertion that matters is
/// about the DTO array the client reads, not about the policy helper.
#[tokio::test]
async fn decision_never_defaults_a_burn_only_subtitle_on_an_hdr_delivery() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;

    let dir = crate::test_temp_path(format!("plurx-hdr-default-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("Harbor.Lights.2019.UHD.BluRay.REMUX.mkv");
    std::fs::write(&path, b"\x00\x00\x00\x18ftypmp42 placeholder").expect("write");
    let probe = plurx_core::domain::ProbeResult {
        duration_ms: Some(600_000),
        container: Some("mkv".into()),
        video_codec: Some("hevc".into()),
        width: Some(3840),
        height: Some(2160),
        bit_depth: Some(10),
        hdr: Some("hdr10".into()),
        hdr_format: Some("hdr10".into()),
        audio_streams: vec![plurx_core::domain::AudioStream {
            index: 0,
            codec: "eac3".into(),
            channels: Some(6),
            language: Some("eng".into()),
            default: true,
            ..Default::default()
        }],
        subtitle_streams: vec![
            // The container's own default, and undeliverable here.
            plurx_core::domain::SubtitleStream {
                index: 0,
                codec: "hdmv_pgs_subtitle".into(),
                language: Some("eng".into()),
                default: true,
                ..Default::default()
            },
            plurx_core::domain::SubtitleStream {
                index: 1,
                codec: "subrip".into(),
                language: Some("eng".into()),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let file = state
        .store
        .upsert_file(s.movie, &path.to_string_lossy(), 99, 1, &probe)
        .await
        .expect("file");

    // `Always`, so the policy is obliged to choose something: "it picked
    // nothing" must not be the reason this passes.
    state
        .store
        .put_setting(plurx_core::store::keys::SUB_MODE, "always")
        .await
        .expect("subtitle mode");

    let (status, body) = call(
        &app,
        get(
            &format!("/api/v1/files/{file}/decision?vcodec=hevc&acodec=eac3&container=mkv&hdr=1"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["delivered_dynamic_range"], "hdr10", "{body}");

    let defaults: Vec<(i64, &str, bool)> = body["subtitles"]
        .as_array()
        .expect("subtitles")
        .iter()
        .map(|track| {
            (
                track["index"].as_i64().expect("index"),
                track["codec"].as_str().expect("codec"),
                track["default"].as_bool().expect("default"),
            )
        })
        .collect();
    assert_eq!(
        defaults,
        vec![(0, "hdmv_pgs_subtitle", false), (1, "subrip", true)],
        "the text track beside the bitmap default is the one a viewer can see: {body}"
    );

    // The manual pick still gets the honest answer — this is a refusal the
    // viewer asked for, and the notice belongs to them.
    let (status, picked) = call(
            &app,
            get(
                &format!(
                    "/api/v1/files/{file}/decision?vcodec=hevc&acodec=eac3&container=mkv&hdr=1&subtitle=0"
                ),
                Some(&admin),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{picked}");
    assert_eq!(picked["selection"]["subtitle_index"], 0, "{picked}");
    assert_eq!(
        picked["selection"]["subtitle_requires_burn_in"], true,
        "{picked}"
    );
    assert_eq!(
        picked["selection"]["subtitle_burn_in_blocked_by_hdr"], true,
        "{picked}"
    );
    assert_eq!(picked["selection"]["subtitle_route"], "burn", "{picked}");

    // And on an SDR display the same file defaults the same way — the
    // bitmap track is still not something a client can render, so the
    // eligibility rule is about deliverability, not only about HDR.
    let (status, sdr) = call(
            &app,
            get(
                &format!(
                    "/api/v1/files/{file}/decision?vcodec=hevc&acodec=eac3&container=mkv&hdr=0&subtitle=1"
                ),
                Some(&admin),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{sdr}");
    assert_eq!(sdr["selection"]["subtitle_route"], "native", "{sdr}");
    assert_eq!(
        sdr["selection"]["subtitle_burn_in_blocked_by_hdr"], false,
        "{sdr}"
    );
}

/// `/decision` used to promise more than the server would accept: a
/// `mov_text` track came back `text: true` and nothing else, so a client
/// offered it, asked for it as a native rendition, and got a 400 from a
/// master that never listed it. `native` closes that gap on the wire —
/// this walks the whole loop on one file that carries all three classes.
#[tokio::test]
async fn decision_marks_which_subtitles_can_be_native_hls_renditions() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;

    let dir = crate::test_temp_path(format!("plurx-subs-dto-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("WEB-DL.mp4");
    std::fs::write(&path, b"\x00\x00\x00\x18ftypmp42 placeholder").expect("write");
    let sub = |index: i64, codec: &str| plurx_core::domain::SubtitleStream {
        index,
        codec: codec.into(),
        language: Some("eng".into()),
        ..Default::default()
    };
    let probe = plurx_core::domain::ProbeResult {
        duration_ms: Some(600_000),
        container: Some("mp4".into()),
        video_codec: Some("h264".into()),
        width: Some(3840),
        height: Some(2160),
        audio_streams: vec![plurx_core::domain::AudioStream {
            index: 0,
            codec: "aac".into(),
            channels: Some(2),
            default: true,
            ..Default::default()
        }],
        subtitle_streams: vec![
            sub(0, "subrip"),
            sub(1, "mov_text"),
            sub(2, "ass"),
            sub(3, "hdmv_pgs_subtitle"),
        ],
        ..Default::default()
    };
    let file = state
        .store
        .upsert_file(s.movie, &path.to_string_lossy(), 88, 1, &probe)
        .await
        .expect("file");

    let (status, body) = call(
        &app,
        get(
            &format!("/api/v1/files/{file}/decision?vcodec=h264&acodec=aac&container=mp4&hdr=0"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let flags: Vec<(&str, bool, bool)> = body["subtitles"]
        .as_array()
        .expect("subtitles")
        .iter()
        .map(|t| {
            (
                t["codec"].as_str().expect("codec"),
                t["text"].as_bool().expect("text"),
                t["native"].as_bool().expect("native"),
            )
        })
        .collect();
    assert_eq!(
        flags,
        vec![
            ("subrip", true, true),
            ("mov_text", true, false),
            ("ass", true, false),
            ("hdmv_pgs_subtitle", false, false),
        ],
        "{body}"
    );

    let (status, selected) = call(
            &app,
            get(
                &format!(
                    "/api/v1/files/{file}/decision?vcodec=h264&acodec=aac&container=mp4&hdr=0&subtitle=3"
                ),
                Some(&admin),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{selected}");
    assert_eq!(selected["selection"]["subtitle_index"], 3, "{selected}");
    assert_eq!(
        selected["selection"]["subtitle_requires_burn_in"], true,
        "bitmap subtitles without an enabled overlay must disclose their cost: {selected}"
    );
    assert_eq!(
        selected["selection"]["subtitle_burn_in_blocked_by_hdr"], false,
        "{selected}"
    );
    assert_eq!(selected["subtitles"][3]["default"], true, "{selected}");
    assert_eq!(selected["method"], "transcode", "{selected}");
    assert_eq!(selected["delivery"]["mode"], "transcode", "{selected}");
    assert!(
        selected["reasons"]
            .as_array()
            .is_some_and(|reasons| reasons.iter().any(|reason| {
                reason
                    .as_str()
                    .is_some_and(|reason| reason.contains("requires burn-in"))
            })),
        "{selected}"
    );

    let (status, off) = call(
            &app,
            get(
                &format!(
                    "/api/v1/files/{file}/decision?vcodec=h264&acodec=aac&container=mp4&hdr=0&subtitle=-1"
                ),
                Some(&admin),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{off}");
    assert_eq!(off["selection"]["subtitle_index"], Value::Null, "{off}");
    assert_eq!(
        off["selection"]["subtitle_requires_burn_in"], false,
        "{off}"
    );
    assert_eq!(
        off["selection"]["subtitle_burn_in_blocked_by_hdr"], false,
        "{off}"
    );
    assert!(
        off["subtitles"]
            .as_array()
            .is_some_and(|tracks| tracks.iter().all(|track| track["default"] == false)),
        "Off must clear the effective subtitle default: {off}"
    );

    let (status, invalid) = call(
            &app,
            get(
                &format!(
                    "/api/v1/files/{file}/decision?vcodec=h264&acodec=aac&container=mp4&hdr=0&subtitle=9"
                ),
                Some(&admin),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    assert_eq!(invalid["error"], "unknown subtitle track", "{invalid}");

    // The promise `native: false` makes, kept: asking for one of these by
    // index is refused before a session is ever spawned.
    for index in [1, 2, 3] {
        let (status, why) = call(
            &app,
            post(
                &format!("/api/v1/files/{file}/hls/sessions"),
                Some(&admin),
                json!({
                    "playback_id": format!("non-native-{index}"),
                    "request_id": format!("non-native-attempt-{index}"),
                    "native_subtitles": true,
                    "subtitle": index
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "index {index}: {why}");
    }

    // And the promise `text: true` makes: the sidecar route accepts
    // `mov_text` and ASS (it only turns bitmap tracks away), so these
    // tracks are still watchable — that is the path a client uses for
    // them. The placeholder MP4 has no real streams, so ffmpeg fails and
    // the answer is a 500; a bitmap track never gets that far.
    for (index, expected) in [
        (1, StatusCode::INTERNAL_SERVER_ERROR),
        (2, StatusCode::INTERNAL_SERVER_ERROR),
        (3, StatusCode::BAD_REQUEST),
    ] {
        assert_eq!(
            status_of(
                &app,
                get_q(&format!(
                    "/api/v1/files/{file}/subs/{index}.vtt?token={admin}"
                )),
            )
            .await,
            expected,
            "sidecar for stream {index}"
        );
    }
}

#[tokio::test]
async fn plex_write_image_and_part_paths() {
    let (app, state, _runtime) = test_state_with_runtime().await;
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;

    let plex = |uri: String| {
        Request::builder()
            .uri(uri)
            .header("x-plex-token", &admin)
            .body(Body::empty())
            .expect("req")
    };

    // timeline writes progress; scrobble / unscrobble flip watched.
    for uri in [
        format!(
            "/:/timeline?ratingKey={}&time=1000&duration=9000000",
            s.movie
        ),
        format!("/:/scrobble?key={}", s.movie),
        format!("/:/unscrobble?key={}", s.movie),
    ] {
        assert!(
            status_of(&app, plex(uri.clone())).await.is_success(),
            "{uri}"
        );
    }
    // Direct-play part on the real seeded file.
    assert!(
        status_of(&app, plex(format!("/library/parts/{}/0/Heat.mp4", s.file)),)
            .await
            .is_success()
    );

    // Image with no artwork set → 404.
    assert_eq!(
        status_of(&app, plex(format!("/library/metadata/{}/thumb", s.movie))).await,
        StatusCode::NOT_FOUND
    );

    // Give the movie a poster on disk, then thumb + photo transcode serve it.
    tokio::fs::create_dir_all(&state.artwork_dir)
        .await
        .expect("mkart");
    tokio::fs::write(state.artwork_dir.join("poster.jpg"), b"\xff\xd8\xff jpeg")
        .await
        .expect("art");
    state
        .store
        .apply_metadata(
            s.movie,
            &plurx_core::domain::MetadataPatch {
                poster_path: Some("poster.jpg".into()),
                ..Default::default()
            },
        )
        .await
        .expect("meta");
    assert!(
        status_of(&app, plex(format!("/library/metadata/{}/thumb", s.movie)))
            .await
            .is_success()
    );
    assert!(status_of(
        &app,
        plex(format!(
            "/photo/:/transcode?url=/library/metadata/{}/thumb",
            s.movie
        )),
    )
    .await
    .is_success());
    // A malformed photo url → 404.
    assert_eq!(
        status_of(&app, plex("/photo/:/transcode?url=/bogus".into())).await,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn images_web_and_auth_paths() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;

    // Native artwork endpoint: a real file, a traversal name, a miss.
    tokio::fs::create_dir_all(&state.artwork_dir)
        .await
        .expect("mkart");
    tokio::fs::write(state.artwork_dir.join("a.jpg"), b"\xff\xd8\xff")
        .await
        .expect("art");
    assert_eq!(
        status_of(&app, get_q(&format!("/api/v1/images/a.jpg?token={admin}"))).await,
        StatusCode::OK
    );
    assert_eq!(
        status_of(&app, get_q(&format!("/api/v1/images/..?token={admin}"))).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status_of(
            &app,
            get_q(&format!("/api/v1/images/missing.jpg?token={admin}"))
        )
        .await,
        StatusCode::NOT_FOUND
    );

    // No APK published → 404; SPA fallback serves the app for non-API paths
    // but a clean JSON 404 under /api.
    assert_eq!(
        status_of(&app, get_q("/download/plurx-android.apk")).await,
        StatusCode::NOT_FOUND
    );
    assert!(status_of(&app, get_q("/some/app/route")).await.is_success());
    assert_eq!(
        status_of(&app, get("/api/v1/nope", Some(&admin))).await,
        StatusCode::NOT_FOUND
    );

    // /me and logout for the signed-in admin; a bad login is rejected.
    assert_eq!(
        status_of(&app, get("/api/v1/me", Some(&admin))).await,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, post("/api/v1/auth/logout", Some(&admin), json!({})))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        call(
            &app,
            post(
                "/api/v1/auth/login",
                None,
                json!({ "username": "paul", "password": "wrong" }),
            ),
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn admin_activity_library_and_trakt_paths() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;

    // Activity detail (any user) + stopping an unknown session (admin).
    assert_eq!(
        status_of(&app, get("/api/v1/activity/detail", Some(&admin))).await,
        StatusCode::OK
    );
    assert_eq!(
        status_of(&app, delete("/api/v1/activity/sessions/nope", Some(&admin))).await,
        StatusCode::NOT_FOUND
    );

    // Library validation rejects unknown kind, empty name, no paths.
    for bad in [
        json!({ "name": "X", "kind": "bogus", "paths": ["/x"] }),
        json!({ "name": "   ", "kind": "movies", "paths": ["/x"] }),
        json!({ "name": "X", "kind": "movies", "paths": [] }),
    ] {
        assert_eq!(
            call(&app, post("/api/v1/libraries", Some(&admin), bad))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    // Scan + refresh the seeded library; a missing library → 404.
    assert!(status_of(
        &app,
        post(
            &format!("/api/v1/libraries/{}/scan", s.lib),
            Some(&admin),
            json!({})
        ),
    )
    .await
    .is_success());
    assert!(status_of(
        &app,
        post(
            &format!("/api/v1/libraries/{}/refresh", s.lib),
            Some(&admin),
            json!({})
        ),
    )
    .await
    .is_success());
    assert_eq!(
        status_of(
            &app,
            post("/api/v1/libraries/999999/scan", Some(&admin), json!({})),
        )
        .await,
        StatusCode::NOT_FOUND
    );

    // Trakt sync (notify only) + unlink (no-op when unlinked) are safe here.
    assert!(
        status_of(&app, post("/api/v1/trakt/sync", Some(&admin), json!({})))
            .await
            .is_success()
    );
    assert!(status_of(&app, delete("/api/v1/trakt/link", Some(&admin)))
        .await
        .is_success());
}

#[tokio::test]
async fn setup_rejects_a_weak_password() {
    // Fresh server, no admin yet: the password-length rule applies.
    let app = test_app();
    assert_eq!(
        call(
            &app,
            post(
                "/api/v1/setup",
                None,
                json!({ "username": "paul", "password": "short" }),
            ),
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
}

/// Seed one movie with two versions: the 2160p Dolby Vision remux and the
/// 720p copy. Returns (library id, item id).
async fn seed_two_version_movie(state: &AppState) -> (i64, i64) {
    use plurx_core::domain::{
        AudioStream, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult,
    };
    let lib = state
        .store
        .create_library(&NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec![std::path::PathBuf::from("/media/movies")],
            anime: false,
        })
        .await
        .expect("lib");
    let item = state
        .store
        .insert_item(&NewItem {
            library_id: lib.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Neon District 2049".into(),
            year: Some(2017),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    state
        .store
        .upsert_file(
            item,
            "/media/movies/Neon District 2049 (2017) 2160p.mkv",
            69_000_000_000,
            1,
            &ProbeResult {
                duration_ms: Some(9_780_000),
                container: Some("mkv".into()),
                video_codec: Some("hevc".into()),
                width: Some(3840),
                height: Some(2160),
                bit_depth: Some(10),
                hdr: Some("dolby_vision".into()),
                hdr_format: Some("Dolby Vision · Profile 7 (HDR10-compatible)".into()),
                bitrate: Some(56_000_000),
                audio_streams: vec![AudioStream {
                    stream_id: None,
                    commentary: false,
                    descriptions: false,
                    profile: None,
                    index: 0,
                    codec: "truehd".into(),
                    channels: Some(8),
                    sample_rate: Some(48_000),
                    channel_layout: None,
                    language: Some("eng".into()),
                    title: None,
                    default: true,
                }],
                ..Default::default()
            },
        )
        .await
        .expect("file a");
    state
        .store
        .upsert_file(
            item,
            "/media/movies/Neon District 2049 (2017) 720p.mp4",
            6_800_000_000,
            1,
            &ProbeResult {
                duration_ms: Some(9_780_000),
                container: Some("mp4".into()),
                video_codec: Some("h264".into()),
                width: Some(1280),
                height: Some(720),
                bitrate: Some(5_000_000),
                audio_streams: vec![AudioStream {
                    stream_id: None,
                    commentary: false,
                    descriptions: false,
                    profile: None,
                    index: 0,
                    codec: "aac".into(),
                    channels: Some(2),
                    sample_rate: Some(48_000),
                    channel_layout: None,
                    language: Some("eng".into()),
                    title: None,
                    default: true,
                }],
                ..Default::default()
            },
        )
        .await
        .expect("file b");
    (lib.id, item)
}

async fn raw_body(app: &Router, uri: &str, token: &str) -> String {
    let resp = app
        .clone()
        .oneshot(get(uri, Some(token)))
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::OK, "{uri}");
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    String::from_utf8(bytes.to_vec()).expect("utf-8")
}

/// The pre-S1 library-list body, captured from the build before the
/// `media` block existed and frozen here as a literal. Only the two epoch
/// stamps are substituted, and they come from the store rather than from
/// the response, so nothing in this golden is derived from the code it
/// judges. Every byte of shape — key order, which optional fields appear,
/// the absence of `media` — is pre-S1's.
const PRE_S1_LIST_BODY: &str = concat!(
    r#"{"items":[{"id":1,"library_id":1,"kind":"movie","parent_id":null,"#,
    r#""title":"Neon District 2049","#,
    // A-03 landed `sort_title` on ItemDto after this golden was captured,
    // for the same reason S3's `genres` did: it is additive on its own
    // terms. It is always present, it is the stored key the library
    // `ORDER BY` already sorted on rather than anything newly computed,
    // and the native clients merge library cursors on it. The decoders on
    // both sides of the fleet skip keys they do not know — Swift's
    // `JSONDecoder` by default, `Net.kt`'s `Json { ignoreUnknownKeys =
    // true }` on Android — so an older client reads this body unchanged.
    // The baseline this test defends therefore moved by exactly one more
    // field. Anything else appearing here is what it is still watching for.
    r#""sort_title":"neon district 2049","#,
    r#""year":2017,"overview":null,"#,
    r#""season_number":null,"episode_number":null,"air_date":null,"#,
    r#""runtime_ms":null,"added_at":{added},"updated_at":{updated},"#,
    // S3 landed `genres` on ItemDto after this golden was captured. It is
    // additive on its own terms (always present, empty rather than absent,
    // and covered by S3's own tests), so the baseline this test defends
    // moved by exactly that one field. Updating the golden is the correct
    // resolution; deleting the test would not be. Anything else appearing
    // here is what it is still watching for.
    r#""recorded_at":null,"tags":[],"genres":[],"tmdb_id":null,"imdb_id":null,"#,
    r#""poster":null,"backdrop":null,"resolution":2160}],"#,
    r#""total":1,"offset":0,"limit":60}"#,
);

/// Additive means additive: a client that does not ask for facts gets the
/// bytes it got before S1 shipped, not "the same JSON modulo a null". A
/// new key — even `"media":null` — is a parse error in the strict decoders
/// on the tolerant-Android side of the fleet, so this is checked as bytes,
/// not as a `serde_json::Value` comparison that would forgive it.
#[tokio::test]
async fn library_list_without_facts_is_byte_identical_to_pre_s1() {
    let (app, state) = test_app_with_state();
    let token = setup_admin(&app).await;
    let (lib, item) = seed_two_version_movie(&state).await;
    let stamped = state
        .store
        .get_item(item)
        .await
        .expect("get")
        .expect("item");
    let expected = PRE_S1_LIST_BODY
        .replace("{added}", &stamped.added_at.to_string())
        .replace("{updated}", &stamped.updated_at.to_string());

    let plain = raw_body(&app, &format!("/api/v1/libraries/{lib}/items"), &token).await;
    assert_eq!(plain, expected, "the default list body moved");
    // Explicitly off, and a value that is not the opt-in: same bytes. The
    // param is a switch, not a hint.
    for uri in [
        format!("/api/v1/libraries/{lib}/items?facts=0"),
        format!("/api/v1/libraries/{lib}/items?sort=title&facts=0"),
    ] {
        assert_eq!(raw_body(&app, &uri, &token).await, expected, "{uri}");
    }
}

/// With the param: one block per playable item, aggregated across every
/// version — and removing that block from the bytes gives back the pre-S1
/// response exactly, which is what "additive" has to mean.
#[tokio::test]
async fn facts_block_aggregates_every_version_of_an_item() {
    let (app, state) = test_app_with_state();
    let token = setup_admin(&app).await;
    let (lib, item) = seed_two_version_movie(&state).await;
    let stamped = state
        .store
        .get_item(item)
        .await
        .expect("get")
        .expect("item");
    let expected = PRE_S1_LIST_BODY
        .replace("{added}", &stamped.added_at.to_string())
        .replace("{updated}", &stamped.updated_at.to_string());

    let body = raw_body(
        &app,
        &format!("/api/v1/libraries/{lib}/items?facts=1"),
        &token,
    )
    .await;
    // The 4K DV remux is the item's face; the 720p copy still counts
    // toward files and bytes. A 720p answer here would be the library
    // reading as worse than it is.
    let block = concat!(
        r#""media":{"files":2,"bytes":75800000000,"video":"HEVC","height":2160,"#,
        r#""hdr":"dolby_vision","hdr_format":"Dolby Vision · Profile 7 (HDR10-compatible)","audio":"TrueHD 7.1","container":"MKV"}"#,
    );
    assert!(body.contains(block), "no aggregate block in {body}");
    assert_eq!(
        body.replace(&format!(",{block}"), ""),
        expected,
        "the facts response is more than pre-S1 plus the block"
    );
}

/// Photos and folders have nothing to badge — a photo has no codec or
/// dynamic range, and a folder's bytes are its children's, not its own.
/// They must come back bare even with the param on, so a client can use
/// "has a media block" as "this is playable".
#[tokio::test]
async fn facts_skip_photos_and_folders() {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    let (app, state) = test_app_with_state();
    let token = setup_admin(&app).await;
    let lib = state
        .store
        .create_library(&NewLibrary {
            name: "Home".into(),
            kind: LibraryKind::Home,
            paths: vec![std::path::PathBuf::from("/media/home")],
            anime: false,
        })
        .await
        .expect("lib");
    let new = |kind, title: &str| NewItem {
        library_id: lib.id,
        kind,
        parent_id: None,
        title: title.to_owned(),
        year: None,
        season_number: None,
        episode_number: None,
    };
    let folder = state
        .store
        .insert_item(&new(ItemKind::Folder, "2019"))
        .await
        .expect("folder");
    let photo = state
        .store
        .insert_item(&new(ItemKind::Photo, "IMG_4021"))
        .await
        .expect("photo");
    let video = state
        .store
        .insert_item(&new(ItemKind::Video, "Beach day"))
        .await
        .expect("video");
    // The photo has a file, so "no block" cannot be an accident of having
    // nothing to aggregate — it is the kind filter doing its job.
    state
        .store
        .upsert_file(
            photo,
            "/media/home/IMG_4021.jpg",
            4_200_000,
            1,
            &ProbeResult {
                container: Some("jpg".into()),
                width: Some(4032),
                height: Some(3024),
                ..Default::default()
            },
        )
        .await
        .expect("photo file");
    state
        .store
        .upsert_file(
            video,
            "/media/home/Beach day.mp4",
            120_000_000,
            1,
            &ProbeResult {
                container: Some("mp4".into()),
                video_codec: Some("h264".into()),
                width: Some(1920),
                height: Some(1080),
                bitrate: Some(8_000_000),
                audio_streams: vec![plurx_core::domain::AudioStream {
                    stream_id: None,
                    commentary: false,
                    descriptions: false,
                    profile: None,
                    index: 0,
                    codec: "aac".into(),
                    channels: Some(2),
                    sample_rate: Some(48_000),
                    channel_layout: None,
                    language: None,
                    title: None,
                    default: true,
                }],
                ..Default::default()
            },
        )
        .await
        .expect("video file");

    let (status, body) = call(
        &app,
        get(
            &format!("/api/v1/libraries/{}/items?facts=1", lib.id),
            Some(&token),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let by_id = |id: i64| -> Value {
        body["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|i| i["id"] == json!(id))
            .cloned()
            .expect("item on the page")
    };
    assert_eq!(by_id(folder)["media"], Value::Null, "folder got a block");
    assert_eq!(by_id(photo)["media"], Value::Null, "photo got a block");
    assert_eq!(
        by_id(video)["media"],
        json!({
            "files": 1, "bytes": 120_000_000, "video": "H.264",
            "height": 1080, "audio": "AAC 2.0", "container": "MP4"
        }),
        "an SDR home video should carry no hdr key at all"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn desktop_drain_holds_direct_response_bodies_and_refuses_range_reconnects() {
    use tower::ServiceExt;
    let state = test_state_without_router();
    let fence = state.cluster.test_fence().clone();
    let app = Router::new()
        .route(
            "/items/one/direct",
            axum::routing::get(|| async {
                axum::body::Body::from_stream(futures_util::stream::pending::<
                    Result<bytes::Bytes, std::io::Error>,
                >())
            }),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            mutable_media_serving_gate,
        ))
        .with_state(state);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/items/one/direct")
                .body(Body::empty())
                .expect("desktop direct-read fixture"),
        )
        .await
        .expect("desktop direct-read fixture");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(fence.restart_drain_status(0).await.admissions_in_flight, 1);
    let token = fence
        .begin_desktop_preparation_until(crate::media_sessions::unix_ms() as u64 + 10_000)
        .await
        .expect("desktop direct-read fixture");
    assert!(!fence.commit_desktop_shutdown(token, 0).await);
    let reconnect = app
        .oneshot(
            Request::builder()
                .uri("/items/one/direct")
                .header("Range", "bytes=1024-")
                .body(Body::empty())
                .expect("desktop direct-read fixture"),
        )
        .await
        .expect("desktop direct-read fixture");
    assert_eq!(reconnect.status(), StatusCode::SERVICE_UNAVAILABLE);
    drop(response);
    assert_eq!(fence.restart_drain_status(0).await.admissions_in_flight, 0);
    assert!(fence.commit_desktop_shutdown(token, 0).await);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn desktop_drain_accounts_internal_proxy_and_post_relay_bodies() {
    use tower::ServiceExt;
    let state = test_state_without_router();
    let fence = state.cluster.test_fence().clone();
    let app = Router::new()
        .route(
            "/internal/media/fragment-index/key",
            axum::routing::get(|| async {
                Body::from_stream(futures_util::stream::pending::<
                    Result<bytes::Bytes, std::io::Error>,
                >())
            }),
        )
        .route(
            "/internal/cluster/media/sessions/relay",
            axum::routing::post(|| async {
                Body::from_stream(futures_util::stream::pending::<
                    Result<bytes::Bytes, std::io::Error>,
                >())
            }),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            desktop_http_admission_gate,
        ))
        .with_state(state);
    let read = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/internal/media/fragment-index/key")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("internal read");
    let relay = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/internal/cluster/media/sessions/relay")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("internal relay");
    assert_eq!(fence.restart_drain_status(0).await.admissions_in_flight, 2);
    let legacy = fence
        .begin_restart_preparation_until(crate::media_sessions::unix_ms() as u64 + 10_000)
        .await
        .expect("legacy token");
    let continued = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/internal/media/fragment-index/key")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("legacy read");
    assert_eq!(continued.status(), StatusCode::OK);
    drop(continued);
    fence.cancel_planned_outage_preparation(legacy, 0).await;
    let token = fence
        .begin_desktop_preparation_until(crate::media_sessions::unix_ms() as u64 + 10_000)
        .await
        .expect("desktop token");
    assert!(!fence.commit_desktop_shutdown(token, 0).await);
    let reconnect = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/internal/cluster/media/sessions/relay")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("refused relay");
    assert_eq!(reconnect.status(), StatusCode::SERVICE_UNAVAILABLE);
    drop(read);
    drop(relay);
    assert!(fence.commit_desktop_shutdown(token, 0).await);
}

/// The forwarded intake change enters maintenance on the node it reaches,
/// and entry waits for that node's admissions to settle. Counted as one,
/// the request waited on itself until the preparation expired.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn forwarded_intake_is_not_an_admission_maintenance_waits_on() {
    use tower::ServiceExt;
    let state = test_state_without_router();
    let fence = state.cluster.test_fence().clone();
    let observed = fence.clone();
    let app = Router::new()
        .route(
            activity_controls::INTAKE_PATH,
            axum::routing::post(move || {
                let fence = observed.clone();
                async move {
                    fence
                        .restart_drain_status(0)
                        .await
                        .admissions_in_flight
                        .to_string()
                }
            }),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            desktop_http_admission_gate,
        ))
        .with_state(state);
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(activity_controls::INTAKE_PATH)
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("forwarded intake");
    assert_eq!(response.status(), StatusCode::OK);
    let seen = response
        .into_body()
        .collect()
        .await
        .expect("intake body")
        .to_bytes();
    assert_eq!(&seen[..], b"0", "the intake request counted itself");
}

#[tokio::test]
async fn display_target_setting_defaults_off_and_saves_despite_unmet_advice() {
    let (app, state) = test_state();
    let admin = setup_admin(&app).await;
    let (_, initial) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(initial["dolby_vision_display_target"], false);
    for enabled in [true, false] {
        let (status, saved) = call(
            &app,
            put(
                "/api/v1/settings",
                Some(&admin),
                json!({"dolby_vision_display_target": enabled}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["dolby_vision_display_target"], enabled);
        assert_eq!(
            state
                .store
                .get_setting(plurx_core::store::keys::DV_DISPLAY_TARGET)
                .await
                .expect("stored"),
            Some(if enabled { "1" } else { "0" }.into())
        );
        let (_, readiness) = call(&app, get("/api/v1/developer/readiness", Some(&admin))).await;
        let item = readiness["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|item| item["id"] == "dolby_vision_display_target")
            .expect("target item");
        assert_eq!(item["enabled"], enabled);
        assert!(item["requirements"]
            .as_array()
            .expect("requirements")
            .iter()
            .any(|row| row["status"] != "met"));
        assert_eq!(
            saved["dolby_vision_hdr_processing"], false,
            "targeting never silently enables HDR10-E"
        );
    }
}

#[tokio::test]
async fn sharing_http_local_name_is_admin_only_and_validates_before_network() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    use plurx_core::{secrets::SharingSecretPurpose, sharing::*};
    let id = uuid::Uuid::new_v4();
    let path = format!("/api/v1/sharing/imports/{id}/name");
    let body = json!({"expected_name":"Source", "name":"Family films"});
    assert_eq!(
        call(&app, put(&path, None, body.clone())).await.0,
        StatusCode::UNAUTHORIZED
    );
    let user = state
        .store
        .create_user("name-reader", "synthetic hash", false)
        .await
        .expect("user");
    state
        .store
        .create_token(
            &plurx_core::auth::hash_token("name-reader-token"),
            user.id,
            None,
        )
        .await
        .expect("token");
    assert_eq!(
        call(&app, put(&path, Some("name-reader-token"), body.clone()))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(&app, put(&path, Some(&admin), body)).await.0,
        StatusCode::NOT_FOUND
    );
    let identity = state.store.sharing_identity(1000).await.expect("identity");
    state
        .store
        .create_share_import(NewImport {
            id,
            source: SharingIdentity {
                server_id: uuid::Uuid::new_v4(),
                catalogue_epoch: uuid::Uuid::new_v4(),
                created_at_ms: 1000,
            },
            source_name: "Source".into(),
            claim_id: uuid::Uuid::new_v4(),
            credential: state
                .sharing
                .key
                .seal_sharing(
                    SharingSecretPurpose::Credential,
                    identity.server_id,
                    id,
                    "name fixture credential",
                )
                .expect("credential"),
            claim_secret: state
                .sharing
                .key
                .seal_sharing(
                    SharingSecretPurpose::Claim,
                    identity.server_id,
                    id,
                    "name fixture invitation",
                )
                .expect("invitation"),
            endpoints: vec![Endpoint {
                ipv4: "100.101.102.103".parse().expect("address"),
                ipv6: None,
                ts_fqdn: "source.fixture.ts.net".into(),
                port: 32443,
                spki_sha256: "a".repeat(64),
            }],
            now_ms: 1000,
        })
        .await
        .expect("import");
    let saved = call(
        &app,
        put(
            &path,
            Some(&admin),
            json!({"expected_name":"Source", "name":"  Family films  "}),
        ),
    )
    .await;
    assert_eq!(saved.0, StatusCode::OK);
    assert_eq!(saved.1["updated"], true);
    assert_eq!(
        state
            .store
            .sharing_import(id)
            .await
            .expect("stored")
            .expect("import")
            .summary
            .source_name,
        "Family films"
    );
    assert_eq!(
        call(
            &app,
            put(
                &path,
                Some(&admin),
                json!({"expected_name":"Source", "name":"Stale rename"})
            )
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    for name in [
        "".to_owned(),
        "  ".to_owned(),
        "x\ncontrol".to_owned(),
        "😀".repeat(33),
    ] {
        assert_eq!(
            call(
                &app,
                put(
                    &path,
                    Some(&admin),
                    json!({"expected_name":"Source", "name":name})
                )
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
    }
    for body in [
        json!({"expected_name":"Source"}),
        json!({"expected_name":"Source", "name":"Name", "source_server_id":uuid::Uuid::new_v4()}),
    ] {
        assert_eq!(
            call(&app, put(&path, Some(&admin), body)).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        call(
            &app,
            post(
                "/api/v1/sharing/imports",
                Some(&admin),
                json!({"invitation":"invalid", "name":"😀".repeat(33)})
            )
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
}

// ---- pipeline contract v2: the targeted-scan seam (`PIPELINE-CONTRACT.md` §5) ----

async fn v2_library(app: &Router, admin: &str, root: &std::path::Path) {
    let (status, body) = call(
        app,
        post(
            "/api/v1/libraries",
            Some(admin),
            json!({ "name": "Movies", "kind": "movies", "paths": [root] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

async fn settle_request(app: &Router, key: &str, id: &str) -> Value {
    for _ in 0..600 {
        let (status, rec) = call(app, get(&format!("/api/v1/scan/requests/{id}"), Some(key))).await;
        assert_eq!(status, StatusCode::OK, "{rec}");
        match rec["status"].as_str() {
            Some("done") => return rec,
            Some("failed") => panic!("scan request failed: {rec}"),
            _ => tokio::time::sleep(std::time::Duration::from_millis(25)).await,
        }
    }
    panic!("scan request {id} never finished");
}

/// Contract v2 §4.2/§5.1: a repeated `request_key` returns the request it
/// created — same id, same result — so a lost response never becomes a
/// second scan; a new attempt suffix is a new request.
#[tokio::test]
async fn a_repeated_request_key_returns_the_same_request_and_result() {
    let (app, state) = test_app_with_state();
    let _worker = scan_worker(&state);
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger", "status:read"])).await;
    let dir = crate::test_tempdir().expect("tmp");
    let movie = dir.path().join("Heat (1995)");
    std::fs::create_dir_all(&movie).expect("mkdir");
    std::fs::write(movie.join("Heat (1995).mkv"), b"x").expect("write");
    v2_library(&app, &admin, dir.path()).await;

    let body =
        json!({ "path": movie, "request_key": "t-9-abc/1/d0/1", "correlation_id": "t-9-abc" });
    let (status, first) = call(&app, post("/api/v1/scan", Some(&key), body.clone())).await;
    assert!(
        status == StatusCode::OK || status == StatusCode::ACCEPTED,
        "{status}: {first}"
    );
    let id = first["request_id"].as_str().expect("request id").to_owned();
    let settled = settle_request(&app, &key, &id).await;

    let (status, replay) = call(&app, post("/api/v1/scan", Some(&key), body.clone())).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a finished replay answers with its result: {replay}"
    );
    assert_eq!(replay["status"], "scanned");
    assert_eq!(
        replay["request_id"],
        id.as_str(),
        "same request, not a new one"
    );
    assert_eq!(replay["items"], settled["items"]);

    let mut next = body.clone();
    next["request_key"] = json!("t-9-abc/1/d0/2");
    let (status, advanced) = call(&app, post("/api/v1/scan", Some(&key), next)).await;
    assert!(
        status == StatusCode::OK || status == StatusCode::ACCEPTED,
        "{status}: {advanced}"
    );
    assert_ne!(
        advanced["request_id"],
        id.as_str(),
        "a new attempt is a fresh scan"
    );
    let path = movie.display().to_string();
    let targeted = state
        .jobs
        .scan_requests()
        .await
        .into_iter()
        .filter(|record| record.path == path)
        .count();
    assert_eq!(targeted, 2, "three POSTs, two requests");

    // Another key with the same request_key is its own request.
    let other = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let (_, theirs) = call(&app, post("/api/v1/scan", Some(&other), body)).await;
    assert_ne!(theirs["request_id"], id.as_str());
}

/// Contract v2 §5.1: containment is lexical first. A path under no root is
/// `422 path_outside_roots` (permanent, and still names the roots); a path
/// under a root that cannot be read right now — the share is unmounted — is
/// `503 path_unreadable` with `Retry-After`, and the same request is
/// accepted once the root is back.
#[tokio::test]
async fn an_unmounted_root_is_a_503_path_unreadable_and_an_outside_path_is_a_422_path_outside_roots(
) {
    let (app, _state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let dir = crate::test_tempdir().expect("tmp");
    let share = dir.path().join("share");
    let movie = share.join("Heat (1995)");
    std::fs::create_dir_all(&movie).expect("mkdir");
    std::fs::write(movie.join("Heat (1995).mkv"), b"x").expect("write");
    v2_library(&app, &admin, &share).await;

    let elsewhere = crate::test_tempdir().expect("tmp2");
    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({ "path": elsewhere.path() }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "path_outside_roots");
    assert_eq!(body["error"], "path is not under any library root");
    assert!(body["roots"]
        .as_array()
        .is_some_and(|roots| !roots.is_empty()));
    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({ "path": share.join("..").join("..").join("etc") }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "`..` is resolved first: {body}"
    );
    assert_eq!(body["code"], "path_outside_roots");

    // Unmount: the root is gone from under the library.
    let unmounted = dir.path().join("share-unmounted");
    std::fs::rename(&share, &unmounted).expect("unmount");
    let response = app
        .clone()
        .oneshot(post("/api/v1/scan", Some(&key), json!({ "path": movie })))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response
            .headers()
            .get(axum::http::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok()),
        Some("60")
    );
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let body: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(body["code"], "path_unreadable", "{body}");
    assert_eq!(body["retry_after_s"], 60);
    assert_eq!(body["root"], share.display().to_string());
    assert!(
        body.get("roots").is_none(),
        "not the outside-roots shape: {body}"
    );

    // An empty mount point (the share is not mounted over it) is the same.
    std::fs::create_dir_all(&share).expect("empty mount point");
    let (status, body) = call(
        &app,
        post("/api/v1/scan", Some(&key), json!({ "path": movie })),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["code"], "path_unreadable");

    // Remounted: the very same request is accepted.
    std::fs::remove_dir(&share).expect("remove mount point");
    std::fs::rename(&unmounted, &share).expect("remount");
    let (status, body) = call(
        &app,
        post("/api/v1/scan", Some(&key), json!({ "path": movie })),
    )
    .await;
    assert!(
        status == StatusCode::OK || status == StatusCode::ACCEPTED,
        "{status}: {body}"
    );
}

/// Regression: a `library-targeted-v1` job holds no `source_io` custody, so a
/// targeted probe that really reads bytes (a real, ffprobe-readable file —
/// not a few placeholder bytes) must read them directly. Routed through the
/// byte service it waits for a grant nothing can give, and the request never
/// leaves `202`.
#[tokio::test]
async fn a_targeted_scan_of_a_readable_media_file_answers_200_placed_within_wait_ms() {
    plurx_core::testfixtures::require_ffmpeg();
    let (app, state) = test_app_with_state();
    let _worker = scan_worker(&state);
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger", "status:read"])).await;
    let dir = crate::test_tempdir().expect("tmp");
    let root = dir.path().canonicalize().expect("canonical");
    std::fs::create_dir_all(&root).expect("mkdir");
    v2_library(&app, &admin, &root).await;
    scan_and_settle(&app, &key, json!({ "path": root })).await;

    // A new, genuinely probeable file lands after the initial scan.
    let folder = root.join("Dune (2021)");
    std::fs::create_dir_all(&folder).expect("mkdir");
    let file = folder.join("Dune (2021).mkv");
    plurx_core::testfixtures::run(
        std::process::Command::new(plurx_core::testfixtures::ffmpeg())
            .args(["-y", "-v", "error", "-f", "lavfi", "-i"])
            .arg("testsrc2=size=64x64:rate=5:duration=1")
            .args(["-c:v", "mpeg4", "-f", "matroska"])
            .arg(&file),
    );
    let meta = std::fs::metadata(&file).expect("stat");
    let mtime_ns = i64::try_from(
        meta.modified()
            .expect("mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("epoch")
            .as_nanos(),
    )
    .expect("fits");

    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({
                "path": folder,
                "request_key": "op/60/d0/1",
                "wait_ms": 20_000,
                "expected_files": [{ "path": file, "bytes": meta.len(), "mtime_ns": mtime_ns }],
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the probe read the file inside wait_ms: {body}"
    );
    let files = body["files"].as_array().expect("per-file report");
    assert_eq!(files.len(), 1, "{body}");
    assert_eq!(files[0]["state"], "placed", "{body}");
    assert_eq!(files[0]["path"], file.display().to_string());
}

/// Contract v2 §4.2/§5.1: with `wait_ms` the answer is a `200` carrying the
/// per-file report when the worker finishes in time. The expected file is a
/// same-path replacement with equal size and the same whole-second mtime —
/// exactly what the size+mtime cache cannot tell from the old file — so it
/// is probed again (counted `updated`, never `unchanged`) and reported with
/// the nanosecond mtime of a fresh `stat`.
#[tokio::test]
async fn wait_ms_returns_200_with_per_file_report_when_the_worker_finishes_in_time() {
    use std::time::{Duration as StdDuration, SystemTime, UNIX_EPOCH};

    let (app, state) = test_app_with_state();
    let _worker = scan_worker(&state);
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger", "status:read"])).await;
    let dir = crate::test_tempdir().expect("tmp");
    let movie = dir.path().join("Heat (1995)");
    std::fs::create_dir_all(&movie).expect("mkdir");
    let file = movie.join("Heat (1995).mkv");
    let second = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs()
        - 60;
    let whole = UNIX_EPOCH + StdDuration::from_secs(second);
    std::fs::write(&file, b"original").expect("write");
    std::fs::File::options()
        .write(true)
        .open(&file)
        .expect("open")
        .set_modified(whole)
        .expect("set mtime");
    v2_library(&app, &admin, dir.path()).await;
    // Index the original first.
    let first = scan_and_settle(&app, &key, json!({ "path": movie })).await;
    assert!(
        first["items"]
            .as_array()
            .is_some_and(|items| !items.is_empty()),
        "{first}"
    );

    // Replace it in place: same size, same whole second, new bytes.
    std::fs::write(&file, b"replaced").expect("replace");
    let replaced = whole + StdDuration::from_millis(500);
    std::fs::File::options()
        .write(true)
        .open(&file)
        .expect("open")
        .set_modified(replaced)
        .expect("set mtime");
    let mtime_ns = i64::try_from(
        replaced
            .duration_since(UNIX_EPOCH)
            .expect("after epoch")
            .as_nanos(),
    )
    .expect("fits");
    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({
                "path": movie,
                "request_key": "t-3-ccc/2/d0/1",
                "wait_ms": 15_000,
                "expected_files": [{ "path": file, "bytes": 8, "mtime_ns": mtime_ns }],
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the worker finished inside wait_ms: {body}"
    );
    assert_eq!(body["status"], "scanned");
    assert_eq!(
        body["report"]["unchanged"], 0,
        "the named file was not skipped: {body}"
    );
    assert_eq!(body["report"]["updated"], 1, "{body}");
    let files = body["files"].as_array().expect("per-file report");
    assert_eq!(files.len(), 1, "{body}");
    assert_eq!(files[0]["state"], "placed");
    assert_eq!(files[0]["path"], file.display().to_string());
    assert_eq!(files[0]["bytes"], 8);
    assert_eq!(
        files[0]["mtime_ns"], mtime_ns,
        "fresh stat, not whole seconds"
    );
    assert!(files[0]["item_id"].as_i64().is_some_and(|id| id > 0));

    // A file that is not there is reported `missing`.
    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({
                "path": movie,
                "wait_ms": 15_000,
                "expected_files": [{ "path": movie.join("Gone.mkv"), "bytes": 1, "mtime_ns": 1 }],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["files"][0]["state"], "missing", "{body}");
}

/// Contract v2 §4.2: the key that created a request may read it back with
/// `scan:trigger` alone, and the record says what it is waiting on and
/// carries the per-file report; another `scan:trigger` key gets 403, and a
/// `status:read` key still reads every request.
#[tokio::test]
async fn the_creating_scan_key_reads_its_own_request_and_another_scan_key_gets_403() {
    let (app, state) = test_app_with_state();
    // No worker: the request stays queued while it is read.
    let admin = setup_admin(&app).await;
    let creator = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let stranger = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let reader = scan_key(&app, &admin, json!(["status:read"])).await;
    let dir = crate::test_tempdir().expect("tmp");
    let movie = dir.path().join("Heat (1995)");
    std::fs::create_dir_all(&movie).expect("mkdir");
    std::fs::write(movie.join("Heat (1995).mkv"), b"x").expect("write");
    v2_library(&app, &admin, dir.path()).await;

    let (status, queued) = call(
        &app,
        post("/api/v1/scan", Some(&creator), json!({ "path": movie })),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
    let id = queued["request_id"]
        .as_str()
        .expect("request id")
        .to_owned();
    let uri = format!("/api/v1/scan/requests/{id}");

    let (status, own) = call(&app, get(&uri, Some(&creator))).await;
    assert_eq!(status, StatusCode::OK, "{own}");
    assert_eq!(own["request_id"], id.as_str());
    assert_eq!(own["status"], "queued");
    assert_eq!(own["waiting_on"], "", "nothing has claimed it yet: {own}");
    assert_eq!(
        own["files"],
        json!([]),
        "a v2 record always carries files: {own}"
    );

    let (status, _) = call(&app, get(&uri, Some(&stranger))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "another key's request");
    let (status, read) = call(&app, get(&uri, Some(&reader))).await;
    assert_eq!(status, StatusCode::OK, "status:read reads every request");
    assert_eq!(read["request_id"], id.as_str());
    let (status, _) = call(&app, get(&uri, Some(&admin))).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a user token is the wrong kind"
    );

    // The library's own scan was created by no key: status:read only.
    let full = state
        .jobs
        .scan_requests()
        .await
        .into_iter()
        .find(|record| record.path.is_empty())
        .expect("the library's initial scan");
    let full_uri = format!("/api/v1/scan/requests/{}", full.request_id);
    let (status, _) = call(&app, get(&full_uri, Some(&creator))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, record) = call(&app, get(&full_uri, Some(&reader))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        record.get("files").is_none(),
        "no sidecar, no files: {record}"
    );
}

#[tokio::test]
async fn an_admin_can_add_one_library_file_and_read_its_durable_result() {
    use plurx_core::domain::{LibraryKind, NewLibrary};

    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let scan_token = scan_key(&app, &admin, json!(["scan:trigger", "status:read"])).await;
    let dir = crate::test_tempdir().expect("library fixture");
    let base = dir.path().canonicalize().expect("canonical");
    let root = base.join("movies");
    let other_root = base.join("other");
    let movie = media(&root, "Heat (1995)", "Heat (1995).mkv");
    let sibling = media(&root, "Dune (2021)", "Dune (2021).mkv");
    let other = media(&other_root, "Brazil (1985)", "Brazil (1985).mkv");
    let mut library_ids = Vec::new();
    // No full scan is admitted. Only the manual file request can add media.
    for (name, root) in [("Movies", &root), ("Other", &other_root)] {
        let library = state
            .store
            .create_library(&NewLibrary {
                name: name.into(),
                kind: LibraryKind::Movies,
                paths: vec![root.clone()],
                anime: false,
            })
            .await
            .expect("create library");
        library_ids.push(library.id);
    }
    let library_id = library_ids[0];
    let other_library = library_ids[1];
    let url = format!("/api/v1/libraries/{library_id}/files");
    let request = |token, path: &Path| post(&url, token, json!({ "path": path }));

    let (status, _) = call(&app, request(Some(&scan_token), &movie)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(&app, request(Some(&admin), &root)).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a folder must not start a scan"
    );
    let (status, body) = call(&app, request(Some(&admin), &other)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "path_outside_library");

    #[cfg(unix)]
    {
        let symlink = root.join("shortcut.mkv");
        std::os::unix::fs::symlink(&movie, &symlink).expect("symlink");
        let (status, _) = call(&app, request(Some(&admin), &symlink)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    let (status, queued) = call(&app, request(Some(&admin), &movie)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
    assert_eq!(queued["status"], "queued");
    let request_id = queued["request_id"].as_str().expect("request id");
    let receipt = format!("{url}/requests/{request_id}");
    let wrong_receipt = format!("/api/v1/libraries/{other_library}/files/requests/{request_id}");
    let (status, _) = call(&app, get(&wrong_receipt, Some(&admin))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&app, get(&receipt, Some(&scan_token))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(
        &app,
        get(
            &format!("/api/v1/scan/requests/{request_id}"),
            Some(&scan_token),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let _worker = scan_worker(&state);
    let (status, result) = call(&app, get(&format!("{receipt}?wait_ms=15000"), Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["status"], "scanned");
    let files = result["files"].as_array().expect("files");
    assert_eq!(files.len(), 1, "{result}");
    assert_eq!(files[0]["state"], "placed", "{result}");
    assert_eq!(files[0]["path"], movie.display().to_string());
    let item_id = files[0]["item_id"].as_i64().expect("item id");
    assert_eq!(result["item_id_text"], item_id.to_string());
    assert!(state
        .store
        .get_file_by_path(&sibling.to_string_lossy())
        .await
        .expect("look up sibling file")
        .is_none());
}

/// A replacement credential never inherits a deleted key's scan ownership or
/// idempotency namespace, even when SQLite reuses its numeric API-key id.
#[tokio::test]
async fn a_recreated_api_key_cannot_read_or_replay_the_deleted_keys_scan() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let creator = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let original = state
        .store
        .api_key_for_hash(&plurx_core::auth::hash_token(&creator))
        .await
        .expect("lookup creator")
        .expect("creator");
    let dir = crate::test_tempdir().expect("library root");
    let movie = dir.path().join("Heat (1995)");
    std::fs::create_dir_all(&movie).expect("movie");
    v2_library(&app, &admin, dir.path()).await;
    let input = json!({"path": movie, "request_key": "delivery/0/movie/1"});
    let (status, first) = call(&app, post("/api/v1/scan", Some(&creator), input.clone())).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{first}");
    let first_id = first["request_id"].as_str().expect("request id");
    let uri = format!("/api/v1/scan/requests/{first_id}");
    let (status, _) = call(
        &app,
        delete_req(&format!("/api/v1/keys/{}", original.id), Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let replacement = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let replacement_row = state
        .store
        .api_key_for_hash(&plurx_core::auth::hash_token(&replacement))
        .await
        .expect("lookup replacement")
        .expect("replacement");
    assert_eq!(replacement_row.id, original.id, "exercise numeric id reuse");
    assert_ne!(replacement_row.key_hash, original.key_hash);
    let (status, _) = call(&app, get(&uri, Some(&replacement))).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a different credential owns the old request"
    );
    let (status, second) = call(
        &app,
        post("/api/v1/scan", Some(&replacement), input.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{second}");
    assert_ne!(
        second["request_id"], first["request_id"],
        "the same request key belongs to a new credential"
    );
    let (status, replay) = call(&app, post("/api/v1/scan", Some(&replacement), input)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{replay}");
    assert_eq!(replay["request_id"], second["request_id"]);
    let second_uri = format!(
        "/api/v1/scan/requests/{}",
        second["request_id"].as_str().expect("new id")
    );
    let (status, _) = call(&app, get(&second_uri, Some(&replacement))).await;
    assert_eq!(status, StatusCode::OK);
}

/// Contract v2 §5.3: the connection test names the library roots Curator
/// expects and hears which plurx can see. Only a configured root or a path
/// under one is looked at; anything else is `outside_roots`, never `stat`ed —
/// and nothing is scanned or queued.
#[tokio::test]
async fn probe_paths_report_visible_missing_and_outside_without_scanning() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let dir = crate::test_tempdir().expect("tmp");
    let movies = dir.path().join("movies");
    let tv = dir.path().join("tv");
    std::fs::create_dir_all(movies.join("Heat (1995)")).expect("movies");
    std::fs::create_dir_all(&tv).expect("tv");
    v2_library(&app, &admin, &movies).await;
    let (status, body) = call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "TV", "kind": "shows", "paths": [tv] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    std::fs::remove_dir(&tv).expect("unmount the tv share");
    let before = state.jobs.scan_requests().await.len();

    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({ "probe_paths": [movies, movies.join("Heat (1995)"), tv, "/etc", "relative/path"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let strings = |value: &Value| -> Vec<String> {
        value
            .as_array()
            .expect("array")
            .iter()
            .map(|entry| entry.as_str().expect("string").to_owned())
            .collect()
    };
    assert_eq!(
        strings(&body["visible"]),
        vec![
            movies.display().to_string(),
            movies.join("Heat (1995)").display().to_string()
        ]
    );
    assert_eq!(strings(&body["missing"]), vec![tv.display().to_string()]);
    assert_eq!(
        strings(&body["outside_roots"]),
        vec!["/etc".to_owned(), "relative/path".to_owned()]
    );
    let roots = strings(&body["roots"]);
    assert!(
        roots.contains(&movies.display().to_string()) && roots.contains(&tv.display().to_string())
    );
    assert_eq!(
        state.jobs.scan_requests().await.len(),
        before,
        "a connection test is not a scan"
    );

    // It needs scan:trigger, like the scan it stands in for.
    let reader = scan_key(&app, &admin, json!(["status:read"])).await;
    let (status, _) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&reader),
            json!({ "probe_paths": [movies] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Neither a path nor a probe: the handler's 400, not the extractor's 422.
    let (status, body) = call(&app, post("/api/v1/scan", Some(&key), json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "path_required");
}

// ---- contract amendment `removed_paths`: forgetting files that left a folder ----

/// A movies library under `root`, indexed by a full scan so its root
/// identity is recorded (removal is checked against it, as reconcile is),
/// with the worker idle afterwards.
async fn indexed_movies(app: &Router, state: &AppState, admin: &str, root: &std::path::Path) {
    use plurx_core::store::background_jobs_library::LibraryWorkQuery;
    v2_library(app, admin, root).await;
    let library = state
        .store
        .list_libraries()
        .await
        .expect("libraries")
        .into_iter()
        .find(|library| library.paths.iter().any(|path| path == root))
        .expect("library");
    let mut drained = false;
    for _ in 0..600 {
        let pending = state
            .store
            .library_work_requests(LibraryWorkQuery {
                pending_only: true,
                limit: 16,
                ..Default::default()
            })
            .await
            .expect("pending");
        if pending.is_empty() {
            drained = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(drained, "the library's own scan never finished");
    let report = plurx_core::scan::scan_library(state.store.as_ref(), &library)
        .await
        .expect("full scan");
    // The fixtures are one-byte placeholders, so a host with a real ffprobe
    // reports each as degraded (catalogued, no media details). That is the
    // only error this scan may have: nothing unreadable, nothing else wrong.
    assert_eq!(report.unreadable, 0, "{report:?}");
    assert_eq!(report.errors, report.degraded, "{report:?}");
}

/// Full-scan requests admitted at or after `since_ms`.
async fn full_scan_requests(state: &AppState, since_ms: i64) -> usize {
    use plurx_core::store::background_jobs_library::{LibraryWorkInput, LibraryWorkQuery};
    state
        .store
        .library_work_requests(LibraryWorkQuery {
            limit: 256,
            ..Default::default()
        })
        .await
        .expect("requests")
        .into_iter()
        .filter(|request| {
            request.created_at_ms >= since_ms
                && matches!(request.input, LibraryWorkInput::Full { .. })
        })
        .count()
}

fn media(dir: &std::path::Path, folder: &str, file: &str) -> std::path::PathBuf {
    let folder = dir.join(folder);
    std::fs::create_dir_all(&folder).expect("mkdir");
    let file = folder.join(file);
    std::fs::write(&file, b"x").expect("write");
    file
}

/// Contract amendment `removed_paths` §4.2: a moved movie's old file is
/// `gone` with the item that held it — removed, because that was its last
/// file — an emptied-and-removed folder is `gone` for what it held, a path
/// plurx never had is `unknown`, and one still on disk is `present` and
/// kept. The request is probe-only: with the library root as its common
/// parent, a new unrelated folder under it is not indexed (nothing walked
/// the root), and no full scan is admitted. The stored record carries the
/// same report.
#[tokio::test]
async fn removed_paths_report_gone_unknown_and_present_and_delete_an_item_left_without_files() {
    let (app, state) = test_app_with_state();
    let _worker = scan_worker(&state);
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let dir = crate::test_tempdir().expect("tmp");
    let root = dir.path().canonicalize().expect("canonical").join("movies");
    let old_dune = media(&root, "Dune (1984)", "Dune.1984.mkv");
    let heat = media(&root, "Heat (1995)", "Heat.1995.mkv");
    let ran = media(&root, "Ran (1985)", "Ran.1985.mkv");
    indexed_movies(&app, &state, &admin, &root).await;
    let file_item = |path: std::path::PathBuf| {
        let store = state.store.clone();
        async move {
            store
                .get_file_by_path(&path.to_string_lossy())
                .await
                .expect("file lookup")
                .map(|file| file.item_id)
        }
    };
    let dune_item = file_item(old_dune.clone()).await.expect("old Dune indexed");
    let ran_item = file_item(ran.clone()).await.expect("Ran indexed");
    let heat_item = file_item(heat.clone()).await.expect("Heat indexed");
    let since_ms = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_millis(),
    )
    .expect("fits");

    // The Re-match: Dune moves to a new folder, Ran's folder goes entirely,
    // and an unrelated folder appears that only a walk would find.
    let new_dune = root.join("Dune (2021)").join("Dune.2021.mkv");
    std::fs::create_dir_all(new_dune.parent().expect("parent")).expect("mkdir");
    std::fs::rename(&old_dune, &new_dune).expect("move");
    std::fs::remove_dir(old_dune.parent().expect("parent")).expect("rmdir");
    std::fs::remove_dir_all(ran.parent().expect("parent")).expect("rm Ran");
    let brazil = media(&root, "Brazil (1985)", "Brazil.1985.mkv");
    let never = root.join("Never (2000)").join("Never.2000.mkv");
    let meta = std::fs::metadata(&new_dune).expect("stat");
    let mtime_ns = i64::try_from(
        meta.modified()
            .expect("mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("epoch")
            .as_nanos(),
    )
    .expect("fits");

    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({
                "path": root,
                "request_key": "op/41/d0/1",
                "wait_ms": 15_000,
                "expected_files": [{ "path": new_dune, "bytes": 1, "mtime_ns": mtime_ns }],
                "removed_paths": [old_dune, ran.parent().expect("folder"), never, heat],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "scanned", "{body}");
    let files = body["files"].as_array().expect("files").clone();
    assert_eq!(files.len(), 5, "{body}");
    assert_eq!(files[0]["state"], "placed", "{body}");
    assert_eq!(files[0]["path"], new_dune.display().to_string());
    assert_eq!(
        files[1],
        json!({"state": "gone", "path": old_dune, "item_id": dune_item, "item_ids": [dune_item],
            "item_removed": true}),
        "{body}"
    );
    assert_eq!(
        files[2],
        json!({"state": "gone", "path": ran.parent().expect("folder"), "item_id": ran_item,
            "item_ids": [ran_item], "item_removed": true}),
        "a removed folder takes what was catalogued below it: {body}"
    );
    assert_eq!(
        files[3],
        json!({"state": "unknown", "path": never}),
        "{body}"
    );
    assert_eq!(
        files[4],
        json!({"state": "present", "path": heat, "reason": "exists"}),
        "{body}"
    );
    assert_eq!(body["report"]["removed_files"], 2, "{body}");

    assert!(state
        .store
        .get_item(dune_item)
        .await
        .expect("item")
        .is_none());
    assert!(state
        .store
        .get_item(ran_item)
        .await
        .expect("item")
        .is_none());
    assert!(
        state
            .store
            .get_item(heat_item)
            .await
            .expect("item")
            .is_some(),
        "a present removed path removes nothing"
    );
    assert!(
        file_item(new_dune.clone()).await.is_some(),
        "the new copy is indexed"
    );
    assert!(
        file_item(brazil).await.is_none(),
        "probe-only: the common parent was not walked"
    );
    assert_eq!(
        full_scan_requests(&state, since_ms).await,
        0,
        "a removal never becomes a full scan"
    );

    let id = body["request_id"].as_str().expect("request id");
    let (status, record) = call(
        &app,
        get(&format!("/api/v1/scan/requests/{id}"), Some(&key)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert_eq!(
        record["files"],
        json!(files),
        "the stored record carries the report"
    );
}

/// Contract amendment `removed_paths`: a removed path whose folder no longer
/// exists — even when that folder is the request's own `path` — is the
/// expected case and reported `gone`, never `503 path_unreadable`. An empty
/// mount point, which is how an unmounted share looks, is `path_unreadable`
/// and removes nothing. A removed path outside `path` is refused, and the
/// connection test advertises the feature.
#[tokio::test]
async fn a_removed_path_whose_folder_is_gone_is_not_path_unreadable_and_an_unmounted_root_removes_nothing(
) {
    let (app, state) = test_app_with_state();
    let _worker = scan_worker(&state);
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let dir = crate::test_tempdir().expect("tmp");
    let root = dir.path().canonicalize().expect("canonical").join("movies");
    let dune = media(&root, "Dune (1984)", "Dune.1984.mkv");
    let heat = media(&root, "Heat (1995)", "Heat.1995.mkv");
    indexed_movies(&app, &state, &admin, &root).await;
    let heat_item = state
        .store
        .get_file_by_path(&heat.to_string_lossy())
        .await
        .expect("lookup")
        .expect("Heat indexed")
        .item_id;

    let (status, body) = call(
        &app,
        post("/api/v1/scan", Some(&key), json!({ "probe_paths": [root] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["features"],
        json!(["removed_paths", "probe_only", "offload"]),
        "{body}"
    );

    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({ "path": root.join("Dune (1984)"), "removed_paths": [heat] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "outside `path`: {body}");

    let folder = dune.parent().expect("folder").to_path_buf();
    std::fs::remove_dir_all(&folder).expect("rm Dune");
    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({ "path": folder, "wait_ms": 15_000, "removed_paths": [dune] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "not path_unreadable: {body}");
    assert_eq!(body["files"][0]["state"], "gone", "{body}");
    assert_eq!(body["files"][0]["item_removed"], true, "{body}");

    // Unmount: the share is gone and an empty mount point stands in for it.
    let away = dir.path().join("movies-unmounted");
    std::fs::rename(&root, &away).expect("unmount");
    std::fs::create_dir_all(&root).expect("empty mount point");
    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({ "path": root, "wait_ms": 15_000, "removed_paths": [heat] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["code"], "path_unreadable", "{body}");
    assert!(
        state
            .store
            .get_item(heat_item)
            .await
            .expect("item")
            .is_some(),
        "an unmounted share never reads as everything gone"
    );
}

/// The explicit `probe_only` flag: a request that sends it records exactly
/// its expected files and walks nothing, even at a library root, while a
/// same-path request that did not send it still gets its walk — they never
/// share a pass, so neither flips the other's mode. Neither is a full scan.
#[tokio::test]
async fn probe_only_requests_never_walk_and_never_share_a_pass_with_a_walking_request() {
    let (app, state) = test_app_with_state();
    let _worker = scan_worker(&state);
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let dir = crate::test_tempdir().expect("tmp");
    let root = dir.path().canonicalize().expect("canonical").join("movies");
    media(&root, "Heat (1995)", "Heat.1995.mkv");
    indexed_movies(&app, &state, &admin, &root).await;
    let since_ms = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_millis(),
    )
    .expect("fits");
    let dune = media(&root, "Dune (2021)", "Dune.2021.mkv");
    let brazil = media(&root, "Brazil (1985)", "Brazil.1985.mkv");
    let mtime_ns = i64::try_from(
        std::fs::metadata(&dune)
            .expect("stat")
            .modified()
            .expect("mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("epoch")
            .as_nanos(),
    )
    .expect("fits");
    let probe = post(
        "/api/v1/scan",
        Some(&key),
        json!({
            "path": root, "wait_ms": 15_000, "probe_only": true,
            "request_key": "op/52/a/1",
            "expected_files": [{ "path": dune, "bytes": 1, "mtime_ns": mtime_ns }],
        }),
    );
    let walk = post(
        "/api/v1/scan",
        Some(&key),
        json!({ "path": root, "wait_ms": 15_000, "request_key": "op/52/b/1" }),
    );
    let ((probe_status, probe_body), (walk_status, walk_body)) =
        tokio::join!(call(&app, probe), call(&app, walk));
    assert_eq!(probe_status, StatusCode::OK, "{probe_body}");
    assert_eq!(walk_status, StatusCode::OK, "{walk_body}");
    assert_eq!(probe_body["files"][0]["state"], "placed", "{probe_body}");
    // The walking request found Brazil; the probe-only one did not need to,
    // and its own pass never looked.
    assert!(
        state
            .store
            .get_file_by_path(&brazil.to_string_lossy())
            .await
            .expect("lookup")
            .is_some(),
        "the request that sent no `probe_only` walked the root"
    );
    assert_eq!(full_scan_requests(&state, since_ms).await, 0);

    // Alone, the probe-only request leaves an unseen sibling alone.
    let ran = media(&root, "Ran (1985)", "Ran.1985.mkv");
    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({ "path": root, "wait_ms": 15_000, "probe_only": true,
                "request_key": "op/52/c/1" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        state
            .store
            .get_file_by_path(&ran.to_string_lossy())
            .await
            .expect("lookup")
            .is_none(),
        "probe-only at a library root indexes no sibling"
    );
}

/// Contract v2 §5.2: a library created now reconciles every six hours unless
/// the caller says otherwise; a library that already exists at `0` keeps `0`
/// through edits until someone opts in.
#[tokio::test]
async fn new_libraries_default_to_six_hourly_scans_and_existing_zero_is_preserved() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let dir = crate::test_tempdir().expect("tmp");
    for name in ["new", "explicit", "existing"] {
        std::fs::create_dir_all(dir.path().join(name)).expect("root");
    }
    let (status, created) = call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "New", "kind": "movies", "paths": [dir.path().join("new")] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["scan_interval_mins"], 360);
    let (status, explicit) = call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "Explicit", "kind": "movies", "paths": [dir.path().join("explicit")],
                    "scan_interval_mins": 0 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{explicit}");
    assert_eq!(
        explicit["scan_interval_mins"], 0,
        "an explicit Never is honoured"
    );
    let (status, body) = call(
        &app,
        post(
            "/api/v1/libraries",
            Some(&admin),
            json!({ "name": "Bad", "kind": "movies", "paths": [dir.path().join("new")],
                    "scan_interval_mins": 5 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // A library from before this release: the column default, untouched.
    let existing = state
        .store
        .create_library(&plurx_core::domain::NewLibrary {
            name: "Existing".into(),
            kind: plurx_core::domain::LibraryKind::Movies,
            paths: vec![dir.path().join("existing")],
            anime: false,
        })
        .await
        .expect("existing library");
    assert_eq!(existing.scan_interval_mins, 0);
    let (status, edited) = call(
        &app,
        put(
            &format!("/api/v1/libraries/{}", existing.id),
            Some(&admin),
            json!({ "name": "Existing (renamed)", "kind": "movies",
                    "paths": [dir.path().join("existing")] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!(
        edited["scan_interval_mins"], 0,
        "an edit never opts a library in"
    );
    let (_, listed) = call(&app, get("/api/v1/libraries", Some(&admin))).await;
    let by_name = |name: &str| {
        listed
            .as_array()
            .expect("libraries")
            .iter()
            .find(|library| library["name"] == name)
            .expect("listed")["scan_interval_mins"]
            .clone()
    };
    assert_eq!(by_name("New"), 360);
    assert_eq!(by_name("Explicit"), 0);
    assert_eq!(by_name("Existing (renamed)"), 0);
}

/// Review #1406 (finding 8): a replayed `request_key` whose request has
/// A targeted request whose job is cancelled is a typed failure, never a
/// fifth status: the record reads `status: failed, code: cancelled`, and a
/// replay of its `request_key` answers that failed request instead of
/// `202 queued` forever, so the caller advances to a new attempt.
#[tokio::test]
async fn a_cancelled_request_reads_failed_cancelled_and_its_replay_answers_it() {
    use plurx_core::store::background_jobs_library::LibraryWorkQuery;

    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let dir = crate::test_tempdir().expect("tmp");
    let movie = dir.path().join("Ronin (1998)");
    std::fs::create_dir_all(&movie).expect("mkdir");
    std::fs::write(movie.join("Ronin (1998).mkv"), b"x").expect("write");
    v2_library(&app, &admin, dir.path()).await;
    let body = json!({ "path": movie, "request_key": "t-9-eee/1/d0/1" });
    let (status, queued) = call(&app, post("/api/v1/scan", Some(&key), body.clone())).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
    let id = queued["request_id"]
        .as_str()
        .expect("request id")
        .to_owned();

    // No worker runs: cancel the queued targeted job as Activity's Cancel does.
    let job_id = state
        .store
        .library_work_requests(LibraryWorkQuery {
            request_id: Some(id.clone()),
            limit: 1,
            ..Default::default()
        })
        .await
        .expect("request")
        .remove(0)
        .job_id;
    let wait_uri = format!("/api/v1/scan/requests/{id}?wait_ms=15000");
    let read = app.clone().oneshot(get(&wait_uri, Some(&key)));
    tokio::pin!(read);
    tokio::select! {
        _ = &mut read => panic!("queued receipt returned before its wait expired"),
        _ = tokio::time::sleep(std::time::Duration::from_millis(25)) => {}
    }
    let (status, cancelled) = call(
        &app,
        post(
            &format!("/api/v1/cluster/jobs/{job_id}/cancel"),
            Some(&admin),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");

    let live = tokio::time::timeout(std::time::Duration::from_secs(3), read)
        .await
        .expect("the live receipt should settle before the wait expires")
        .expect("live receipt response");
    assert_eq!(live.status(), StatusCode::OK);
    assert_eq!(live.headers()["x-cinema-scan-wait"], "1");
    let bytes = axum::body::to_bytes(live.into_body(), 64 * 1024)
        .await
        .expect("read live receipt body");
    let live: Value = serde_json::from_slice(&bytes).expect("decode live receipt");
    assert_eq!(live["status"], "failed");
    assert_eq!(live["code"], "cancelled");
    let (status, record) = call(
        &app,
        get(&format!("/api/v1/scan/requests/{id}"), Some(&key)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert_eq!(record["status"], "failed", "{record}");
    assert_eq!(record["code"], "cancelled", "{record}");
    assert!(
        record["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty()),
        "{record}"
    );

    let (status, replay) = call(&app, post("/api/v1/scan", Some(&key), body)).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{replay}");
    assert_eq!(replay["code"], "cancelled", "{replay}");
    assert_eq!(replay["status"], "failed");
    assert_eq!(replay["request_id"], id.as_str(), "the same request");
}

/// failed answers with that request — its `request_id`, `status: failed` and
/// `error`, under a typed code — not a bare 500.
#[tokio::test]
async fn a_replayed_failed_request_answers_with_its_request() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger", "status:read"])).await;
    let dir = crate::test_tempdir().expect("tmp");
    let movie = dir.path().join("Heat (1995)");
    std::fs::create_dir_all(&movie).expect("mkdir");
    std::fs::write(movie.join("Heat (1995).mkv"), b"x").expect("write");
    v2_library(&app, &admin, dir.path()).await;
    let body = json!({ "path": movie, "request_key": "t-8-ddd/1/d0/1" });
    let (status, queued) = call(&app, post("/api/v1/scan", Some(&key), body.clone())).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
    let id = queued["request_id"]
        .as_str()
        .expect("request id")
        .to_owned();

    // The library goes away before a worker reaches the request, which then
    // fails with "library no longer exists".
    let library = state.store.list_libraries().await.expect("libraries")[0].id;
    let (status, _) = call(
        &app,
        delete_req(&format!("/api/v1/libraries/{library}"), Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let _worker = scan_worker(&state);
    for _ in 0..600 {
        let (_, rec) = call(
            &app,
            get(&format!("/api/v1/scan/requests/{id}"), Some(&key)),
        )
        .await;
        if rec["status"] == "failed" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let (status, replay) = call(&app, post("/api/v1/scan", Some(&key), body)).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{replay}");
    assert_eq!(replay["code"], "scan_failed");
    assert_eq!(replay["status"], "failed");
    assert_eq!(replay["request_id"], id.as_str(), "the same request");
    assert!(
        replay["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty()),
        "{replay}"
    );
}

/// Review #1408 (finding 14) and #1406 (finding 9): a symlink beneath a root
/// is `outside_roots` without ever being followed, and `probe_paths` with a
/// `path` is refused rather than silently answered as one or the other.
#[cfg(unix)]
#[tokio::test]
async fn probe_paths_never_follow_a_symlink_and_refuse_a_path_beside_them() {
    let (app, _state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let dir = crate::test_tempdir().expect("tmp");
    let movies = dir.path().join("movies");
    let secret = dir.path().join("secret");
    std::fs::create_dir_all(&movies).expect("movies");
    std::fs::create_dir_all(&secret).expect("secret");
    std::os::unix::fs::symlink(&secret, movies.join("escape")).expect("symlink");
    v2_library(&app, &admin, &movies).await;
    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({ "probe_paths": [movies.join("escape"), movies.join("escape").join("inner")] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["visible"], json!([]), "{body}");
    assert_eq!(
        body["outside_roots"].as_array().map(Vec::len),
        Some(2),
        "{body}"
    );
    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({ "path": movies, "probe_paths": [movies] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "probe_paths_with_path");
}

// ---- Offload: Curator deleted the files, the title stays ----

/// A fake Curator webhook answering every call with `answer`, recording the
/// request bodies and the key it saw.
async fn fake_curator(
    answer: Value,
) -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<(String, Value)>>>,
) {
    use axum::routing::post as axpost;
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = seen.clone();
    let router = axum::Router::new().route(
        "/api/v1/webhooks/plurx",
        axpost(
            move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| {
                let sink = sink.clone();
                let answer = answer.clone();
                async move {
                    let key = headers
                        .get("x-api-key")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_owned();
                    sink.lock().expect("lock").push((key, body));
                    axum::Json(answer)
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (base, seen)
}

/// Offload an item the way a removal does: its files go and the reconcile
/// marks it in its own transaction.
async fn offload_item(state: &AppState, item_id: i64) {
    let item = state
        .store
        .get_item(item_id)
        .await
        .expect("get")
        .expect("item");
    let library = state
        .store
        .list_libraries()
        .await
        .expect("libraries")
        .into_iter()
        .find(|library| library.id == item.library_id)
        .expect("library");
    let files: Vec<i64> = state
        .store
        .files_for_item(item_id)
        .await
        .expect("files")
        .iter()
        .map(|file| file.id)
        .collect();
    state
        .store
        .ensure_library_root_fingerprint(library.id, &library.paths, "offload-test", true)
        .await
        .expect("root");
    state
        .store
        .reconcile_library(
            library.id,
            "offload-test",
            &files,
            files.len() as u64,
            &[item_id],
            1_700_000_000,
        )
        .await
        .expect("reconcile");
}

/// An offloaded episode keeps its place in the rails and the rollups: Next
/// Up returns it flagged, Continue Watching never does, the season counts it
/// as offloaded without being offloaded itself, and once every episode is
/// offloaded the show and season are flagged and leave the default grid.
#[tokio::test]
async fn offloaded_episodes_roll_up_and_ride_the_rails_flagged() {
    use plurx_core::domain::{ItemKind, NewItem};
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    let ep2 = state
        .store
        .insert_item(&NewItem {
            library_id: seed.lib,
            kind: ItemKind::Episode,
            parent_id: Some(seed.season),
            title: "The Detail".into(),
            year: None,
            season_number: Some(1),
            episode_number: Some(2),
        })
        .await
        .expect("ep2");
    let (status, _) = call(
        &app,
        post(
            &format!("/api/v1/items/{}/scrobble", seed.ep),
            Some(&admin),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    offload_item(&state, ep2).await;

    let (_, hubs) = call(&app, get("/api/v1/hubs", Some(&admin))).await;
    let next: Vec<&Value> = hubs["next_up"]
        .as_array()
        .expect("next_up")
        .iter()
        .collect();
    let entry = next
        .iter()
        .find(|item| item["id"].as_i64() == Some(ep2))
        .unwrap_or_else(|| panic!("next up still offers the offloaded episode: {hubs}"));
    assert_eq!(
        entry["offloaded"], true,
        "flagged, so a client can offer Get it back: {entry}"
    );
    let resuming = hubs["continue_watching"].to_string();
    assert!(
        !resuming.contains(&format!("\"id\":{ep2},")),
        "never resumable: {hubs}"
    );

    // Partial: the season counts one offloaded leaf but plays on.
    let (_, season) = call(
        &app,
        get(&format!("/api/v1/items/{}", seed.season), Some(&admin)),
    )
    .await;
    assert_eq!(season["item"]["rollup"]["offloaded"], 1, "{season}");
    assert_ne!(
        season["item"]["offloaded"], true,
        "one episode is still on disk: {season}"
    );

    // Every episode gone: the containers read as offloaded and leave the grid.
    offload_item(&state, seed.ep).await;
    let (_, season) = call(
        &app,
        get(&format!("/api/v1/items/{}", seed.season), Some(&admin)),
    )
    .await;
    assert_eq!(season["item"]["offloaded"], true, "{season}");
    let (_, show) = call(
        &app,
        get(&format!("/api/v1/items/{}", seed.show), Some(&admin)),
    )
    .await;
    assert_eq!(show["item"]["offloaded"], true, "{show}");
    let grid = |query: &str| {
        let uri = format!("/api/v1/libraries/{}/items{query}", seed.lib);
        let app = app.clone();
        let admin = admin.clone();
        async move { call(&app, get(&uri, Some(&admin))).await.1.to_string() }
    };
    assert!(!grid("").await.contains("The Wire"), "hidden by default");
    assert!(grid("?presence=offloaded").await.contains("The Wire"));
    let (_, search) = call(&app, get("/api/v1/search?q=Wire", Some(&admin))).await;
    assert!(
        search.to_string().contains("\"offloaded\":true"),
        "search flags it: {search}"
    );

    // The Plex facade has nothing to play, so it neither lists nor finds them.
    let plex = |uri: String| {
        Request::builder()
            .uri(uri)
            .header("x-plex-token", &admin)
            .body(Body::empty())
            .expect("req")
    };
    let (status, body) = body_of(&app, plex("/search?query=Wire".into())).await;
    assert!(status.is_success());
    assert!(
        !String::from_utf8_lossy(&body).contains("The Wire"),
        "plex search hides it"
    );
    assert_eq!(
        status_of(&app, plex(format!("/library/metadata/{}", ep2))).await,
        StatusCode::NOT_FOUND
    );
}

/// The `features` of a connection test (`probe_paths` with no `path`).
async fn probe_features(app: &Router, key: &str, path: &Path) -> Value {
    let (status, body) = call(
        app,
        post("/api/v1/scan", Some(key), json!({ "probe_paths": [path] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["features"].clone()
}

/// The connection test advertises `binge` only while this server sends
/// binge plan state: the Curator webhook is set and every node in the
/// cluster advertises the binge capability. Unpaired, or mid-upgrade, it
/// is left out.
#[tokio::test]
async fn the_connection_test_advertises_binge_only_when_paired_and_the_cluster_is_ready() {
    use plurx_core::store::binge::BINGE_CAPABILITY;
    let dir = crate::test_tempdir().expect("tmp");
    let path = dir.path().join("plurx.db");
    let store = SqliteStore::open(&path).expect("store");
    let state = test_state_with_store(Arc::new(store), "test-node".into());
    let app = router(state);
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let base = json!(["removed_paths", "probe_only", "offload"]);
    let with_binge = json!(["removed_paths", "probe_only", "offload", "binge"]);

    assert_eq!(
        probe_features(&app, &key, dir.path()).await,
        base,
        "unpaired"
    );
    pair_curator(&app, &admin, "http://127.0.0.1:9").await;
    assert_eq!(probe_features(&app, &key, dir.path()).await, with_binge);

    let roster = rusqlite::Connection::open(&path).expect("roster connection");
    roster
        .execute_batch(
            "CREATE TABLE cluster_nodes(node_id TEXT PRIMARY KEY, last_seen_at INTEGER, removed_at INTEGER);
             CREATE TABLE cluster_node_capabilities(node_id TEXT, capability TEXT, last_seen_at INTEGER,
               PRIMARY KEY(node_id, capability));
             INSERT INTO cluster_nodes VALUES('a', 100, NULL), ('b', 100, NULL);",
        )
        .expect("roster");
    roster
        .execute(
            "INSERT INTO cluster_node_capabilities VALUES('a', ?1, 100)",
            [BINGE_CAPABILITY],
        )
        .expect("a advertises binge");
    assert_eq!(
        probe_features(&app, &key, dir.path()).await,
        base,
        "node b has not upgraded"
    );
    roster
        .execute(
            "INSERT INTO cluster_node_capabilities VALUES('b', ?1, 100)",
            [BINGE_CAPABILITY],
        )
        .expect("b advertises binge");
    assert_eq!(probe_features(&app, &key, dir.path()).await, with_binge);
}

async fn pair_curator(app: &Router, admin: &str, url: &str) {
    let (status, _) = call(
        app,
        put(
            "/api/v1/settings",
            Some(admin),
            json!({ "monarr_url": url, "monarr_api_key": "curator-key" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

/// Two indexed movies, Dune offloaded through a probe-only scan: the report
/// says `offloaded`, the item survives flagged, the library hides it by
/// default, and `presence` brings it back.
#[tokio::test]
async fn an_offloaded_title_stays_flagged_listed_on_request_and_searchable() {
    let (app, state) = test_app_with_state();
    let _worker = scan_worker(&state);
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["scan:trigger"])).await;
    let dir = crate::test_tempdir().expect("tmp");
    let root = dir.path().canonicalize().expect("canonical").join("movies");
    let dune = media(&root, "Dune (1984)", "Dune.1984.mkv");
    let _heat = media(&root, "Heat (1995)", "Heat.1995.mkv");
    indexed_movies(&app, &state, &admin, &root).await;
    let dune_item = state
        .store
        .get_file_by_path(&dune.to_string_lossy())
        .await
        .expect("lookup")
        .expect("indexed")
        .item_id;
    std::fs::remove_file(&dune).expect("unlink");

    let (status, body) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({
                "path": root,
                "request_key": "op/51/d0/1",
                "wait_ms": 15_000,
                "offloaded_paths": [dune],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let files = body["files"].as_array().expect("files");
    assert_eq!(files.len(), 1, "{body}");
    assert_eq!(files[0]["state"], "offloaded", "{body}");
    assert_eq!(files[0]["item_id"], dune_item, "{body}");

    let item = state
        .store
        .get_item(dune_item)
        .await
        .expect("get")
        .expect("kept");
    assert!(item.offloaded_at.is_some(), "the last file left: marked");

    let (_, detail) = call(
        &app,
        get(&format!("/api/v1/items/{dune_item}"), Some(&admin)),
    )
    .await;
    assert_eq!(detail["item"]["offloaded"], true, "{detail}");

    let titles = |body: &Value| -> Vec<String> {
        body["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|i| i["title"].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    let library = state.store.list_libraries().await.expect("libs")[0].id;
    let list = |query: &'static str| {
        let uri = format!("/api/v1/libraries/{library}/items{query}");
        let app = app.clone();
        let admin = admin.clone();
        async move { call(&app, get(&uri, Some(&admin))).await }
    };
    let (_, on_disk) = list("").await;
    assert_eq!(titles(&on_disk).len(), 1, "default hides it: {on_disk}");
    let (_, offloaded) = list("?presence=offloaded").await;
    assert_eq!(titles(&offloaded).len(), 1, "{offloaded}");
    assert_eq!(offloaded["items"][0]["offloaded"], true, "{offloaded}");
    let (_, everything) = list("?presence=everything").await;
    assert_eq!(titles(&everything).len(), 2, "{everything}");
    let (status, _) = list("?presence=sideways").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (_, search) = call(&app, get("/api/v1/search?q=Dune", Some(&admin))).await;
    assert!(
        search.to_string().contains("\"offloaded\":true"),
        "search includes offloaded titles, flagged: {search}"
    );

    // Replay of the same request reports the same answer and changes nothing.
    let (_, again) = call(
        &app,
        post(
            "/api/v1/scan",
            Some(&key),
            json!({ "path": root, "request_key": "op/51/d0/1", "wait_ms": 15_000, "offloaded_paths": [dune] }),
        ),
    )
    .await;
    assert_eq!(again["files"], body["files"], "{again}");
}

/// Get it back: an admin's press reaches Curator with the ids and the key;
/// the answer is read through; an old Curator, an unreachable one, a title
/// that is not offloaded, a title without ids and a non-admin each get their
/// own plain answer.
#[tokio::test]
async fn get_it_back_asks_curator_and_says_what_it_answered() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    state
        .store
        .apply_metadata(
            seed.movie,
            &plurx_core::domain::MetadataPatch {
                tmdb_id: Some(603),
                ..Default::default()
            },
        )
        .await
        .expect("tmdb");
    let uri = format!("/api/v1/items/{}/get-it-back", seed.movie);

    let (status, body) = call(&app, post(&uri, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "not_offloaded", "{body}");

    offload_item(&state, seed.movie).await;

    let (status, body) = call(&app, post(&uri, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "curator_not_configured", "{body}");

    let (base, seen) =
        fake_curator(json!({"matched": true, "mediaItemId": 9, "state": "searching"})).await;
    pair_curator(&app, &admin, &base).await;
    let (status, body) = call(&app, post(&uri, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "searching", "{body}");
    assert_eq!(body["matched"], true, "{body}");
    {
        let seen = seen.lock().expect("lock");
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, "curator-key");
        assert_eq!(seen[0].1["event"], "reacquire");
        assert_eq!(seen[0].1["kind"], "movie");
        assert_eq!(seen[0].1["tmdb"], 603);
    }
    let status_uri = format!("/api/v1/items/{}/offload-status", seed.movie);
    let (status, body) = call(&app, get(&status_uri, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(seen.lock().expect("lock")[1].1["event"], "reacquire_status");

    let (busy, _) = fake_curator(json!({"matched": true, "state": "offloading"})).await;
    pair_curator(&app, &admin, &busy).await;
    let (_, body) = call(&app, post(&uri, Some(&admin), json!({}))).await;
    assert_eq!(
        body["message"], "Curator is still offloading this; try again shortly.",
        "{body}"
    );
    let (still, _) = fake_curator(
        json!({"matched": true, "state": "offloaded", "message": "Not started: no indexer"}),
    )
    .await;
    pair_curator(&app, &admin, &still).await;
    let (_, body) = call(&app, post(&uri, Some(&admin), json!({}))).await;
    assert_eq!(body["message"], "Not started: no indexer", "{body}");
    let (odd, _) = fake_curator(json!({"matched": true, "state": "future_state"})).await;
    pair_curator(&app, &admin, &odd).await;
    let (status, body) = call(&app, post(&uri, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["message"], "Curator answered future_state.", "{body}");

    // A Curator that predates the feature answers without a state.
    let (old, _) = fake_curator(json!({"ok": true})).await;
    pair_curator(&app, &admin, &old).await;
    let (status, body) = call(&app, post(&uri, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["code"], "curator_too_old", "{body}");

    pair_curator(&app, &admin, "http://127.0.0.1:1").await;
    let (status, body) = call(&app, post(&uri, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["code"], "curator_unreachable", "{body}");

    // No ids: Curator cannot be asked.
    offload_item(&state, seed.movie).await;
    call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({"username":"viewer","password":"longenough"}),
        ),
    )
    .await;
    let (_, login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({"username":"viewer","password":"longenough"}),
        ),
    )
    .await;
    let viewer = login["token"].as_str().expect("token");
    let (status, _) = call(&app, post(&uri, Some(viewer), json!({}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "Get it back is for admins");
}

/// Per-root source readers are the normal settings surface. Each root has a
/// default of two maintenance readers plus a live-demand slot; root overrides
/// and explicit aggregate domain caps can be changed without stopping leases.
#[tokio::test]
async fn source_readers_per_root_setting_round_trips_and_rejects_only_bad_input() {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    use plurx_core::store::background_jobs::{
        ClaimJob, ClaimOutcome, EnqueueJob, JobKind, JobPayload, JobRequest,
    };

    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Source Capacity".into(),
            kind: LibraryKind::Movies,
            paths: vec![std::path::PathBuf::from("/source-capacity")],
            anime: false,
        })
        .await
        .expect("library");
    let item = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Capacity".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let file_id = state
        .store
        .upsert_file(
            item,
            "/source-capacity/capacity.mkv",
            100,
            1,
            &ProbeResult::default(),
        )
        .await
        .expect("file");
    let roots = crate::source_custody::capacity::root_inventory(
        &state.store.list_libraries().await.expect("libraries"),
    );
    let root_id = roots.first().expect("library root").id.clone();

    let (_, before) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(before["source_readers_per_root"], 2);
    assert_eq!(before["source_readers_root_overrides"], json!({}));

    let (status, raised) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "source_readers_per_root": 3 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{raised}");
    let now = crate::state::clock_ms();
    for index in 0..3 {
        let id = uuid::Uuid::new_v4().to_string();
        state
            .store
            .enqueue_job(EnqueueJob {
                id: id.clone(),
                payload: JobPayload::FragmentIndexBuild {
                    file_id,
                    source_generation: "source:1".into(),
                    source_size: 100,
                    source_mtime: 1,
                    source_sha256: "d".repeat(64),
                    cache_key: format!("{index:064}"),
                    pipeline_digest: "a".repeat(64),
                },
                dedupe_key: format!("fragment:{index}"),
                priority: 1,
                not_before_ms: now,
                now_ms: now,
                request: JobRequest {
                    scope: "user:1".into(),
                    request_id: uuid::Uuid::new_v4().to_string(),
                    request_digest: "b".repeat(64),
                    consumer_kind: "analysis".into(),
                    consumer_ref: format!("analysis:{index}"),
                    target_node_id: None,
                    deadline_ms: None,
                    retain_identity: false,
                },
            })
            .await
            .expect("enqueue");
        let outcome = state
            .store
            .claim_job(ClaimJob {
                job_id: id,
                expected_revision: 0,
                node_id: state.node_id.clone(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::FragmentIndexBuild,
                payload_version: 1,
                now_ms: now,
                dispatched_at_ms: now,
            })
            .await
            .expect("claim");
        assert!(
            matches!(outcome, ClaimOutcome::Claimed { .. }),
            "{outcome:?}"
        );
    }

    let (status, lowered) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "source_readers_per_root": 1 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "lowering never refuses: {lowered}");
    assert_eq!(lowered["source_readers_per_root"], 1);
    let (status, summary) = call(&app, get("/api/v1/analysis/summary", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    let root = summary["source_capacity"]["roots"]
        .as_array()
        .and_then(|roots| {
            roots
                .iter()
                .find(|root| root["root_id"] == root_id.as_str())
        })
        .cloned()
        .expect("root capacity");
    assert_eq!(root["maintenance"], 3, "{summary}");
    assert_eq!(root["readers"], 1);
    assert_eq!(root["waiting_to_apply"], true, "applies as readers finish");
    let node = summary["source_capacity"]["nodes"]
        .as_array()
        .and_then(|nodes| {
            nodes
                .iter()
                .find(|node| node["node_id"] == state.node_id.as_str())
        })
        .expect("informational node occupancy");
    assert!(
        node.get("readers").is_none(),
        "node rows do not impose a cap"
    );

    let (status, overridden) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({ "source_readers_root_overrides": { (root_id.clone()): 4 },
                    "storage_domain_source_readers": { "nas": 2 } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{overridden}");
    assert_eq!(
        overridden["source_readers_root_overrides"],
        json!({(root_id.clone()): 4})
    );
    assert_eq!(
        overridden["storage_domain_source_readers"],
        json!({"nas": 2})
    );

    let (status, cleared) = call(
        &app,
        put(
            "/api/v1/settings",
            Some(&admin),
            json!({
                "source_readers_root_overrides": { (root_id.clone()): null },
                "storage_domain_source_readers": { "nas": null }
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(
        cleared["source_readers_root_overrides"],
        json!({}),
        "use default"
    );
    assert_eq!(
        cleared["storage_domain_source_readers"],
        json!({}),
        "unlimited"
    );

    for body in [
        json!({ "source_readers_per_root": 0 }),
        json!({ "source_readers_per_root": 17 }),
        json!({ "source_readers_root_overrides": { "node-x": 2 } }),
        json!({ "source_readers_root_overrides": { "99/2F72656D6F766564": 2 } }),
        json!({ "source_readers_root_overrides": { (root_id.clone()): 17 } }),
        json!({ "storage_domain_source_readers": { "nas": 0 } }),
    ] {
        let (status, refused) =
            call(&app, put("/api/v1/settings", Some(&admin), body.clone())).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{body} was accepted: {refused}"
        );
    }
    let (_, after) = call(&app, get("/api/v1/settings", Some(&admin))).await;
    assert_eq!(
        after["source_readers_per_root"], 1,
        "a refused write changes nothing"
    );
    assert_eq!(after["source_readers_root_overrides"], json!({}));
}

// ---------------------------------------------------------------------------
// Custom tags, rows and Home layout (docs/features/CUSTOM-TAGS-PLAN.md §3, §7)
// ---------------------------------------------------------------------------

async fn curation_viewer(app: &Router, admin: &str, name: &str) -> (i64, String) {
    let (status, created) = call(
        app,
        post(
            "/api/v1/users",
            Some(admin),
            json!({"username": name, "password": "longenough"}),
        ),
    )
    .await;
    assert!(status.is_success(), "{created}");
    let (_, login) = call(
        app,
        post(
            "/api/v1/auth/login",
            None,
            json!({"username": name, "password": "longenough"}),
        ),
    )
    .await;
    (
        created["id"].as_i64().expect("user id"),
        login["token"].as_str().expect("token").to_owned(),
    )
}

/// §3: private tags are anyone's; household tags need the grant (admins hold
/// it implicitly); someone else's private tag is invisible, not forbidden;
/// a viewer's checklist can never strip or add a household tag it cannot edit.
#[tokio::test]
async fn curation_permissions_follow_scope_and_the_manage_tags_grant() {
    let state = test_state_without_router();
    let app = router(state.clone());
    let seed = seed_content(&state).await;
    let admin = setup_admin(&app).await;
    let (viewer_id, viewer) = curation_viewer(&app, &admin, "viewer").await;

    let (status, _) = call(
        &app,
        post(
            "/api/v1/tags",
            Some(&viewer),
            json!({"name": "Gay-themed", "scope": "household"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "no grant, no household tag");
    let (status, mine) = call(
        &app,
        post(
            "/api/v1/tags",
            Some(&viewer),
            json!({"name": "rewatch", "scope": "private"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{mine}");
    let (status, house) = call(
        &app,
        post(
            "/api/v1/tags",
            Some(&admin),
            json!({"name": "Gay-themed", "scope": "household", "color": "violet"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{house}");
    let (status, _) = call(
        &app,
        post(
            "/api/v1/tags",
            Some(&admin),
            json!({"name": " gay-THEMED ", "scope": "household"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "one key per scope");
    let house_id = house["id"].as_i64().expect("id");
    let mine_id = mine["id"].as_i64().expect("id");

    // The admin cannot see the viewer's private tag at all.
    let (_, admin_tags) = call(&app, get("/api/v1/tags", Some(&admin))).await;
    let ids: Vec<i64> = admin_tags["tags"]
        .as_array()
        .expect("tags")
        .iter()
        .map(|t| t["id"].as_i64().expect("id"))
        .collect();
    assert_eq!(ids, vec![house_id], "{admin_tags}");
    assert_eq!(
        call(
            &app,
            get(&format!("/api/v1/tags/{mine_id}/items"), Some(&admin))
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );

    // Without the grant the viewer sees the household tag but cannot apply it.
    let (_, viewer_tags) = call(&app, get("/api/v1/tags", Some(&viewer))).await;
    assert_eq!(viewer_tags["can_manage_household"], false, "{viewer_tags}");
    let item_tags = format!("/api/v1/items/{}/tags", seed.movie);
    let (status, _) = call(
        &app,
        put(&item_tags, Some(&viewer), json!({"tag_ids": [house_id]})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = call(
        &app,
        put(&item_tags, Some(&admin), json!({"tag_ids": [house_id]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The viewer's own checklist (private tag only) leaves the household tag on.
    let (status, body) = call(
        &app,
        put(&item_tags, Some(&viewer), json!({"tag_ids": [mine_id]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let names: Vec<&str> = body["tags"]
        .as_array()
        .expect("tags")
        .iter()
        .map(|t| t["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names, vec!["Gay-themed", "rewatch"], "{body}");
    // Episodes follow their show; they are not tagged on their own.
    let (status, _) = call(
        &app,
        put(
            &format!("/api/v1/items/{}/tags", seed.ep),
            Some(&admin),
            json!({"tag_ids": [house_id]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Granting manage_tags lets the viewer curate household tags; revoking takes it back.
    let grants = format!("/api/v1/users/{viewer_id}/grants");
    assert_eq!(
        call(
            &app,
            put(&grants, Some(&viewer), json!({"grants": ["manage_tags"]}))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let (status, body) = call(
        &app,
        put(&grants, Some(&admin), json!({"grants": ["manage_tags"]})),
    )
    .await;
    assert_eq!(
        (status, body["grants"].clone()),
        (StatusCode::OK, json!(["manage_tags"]))
    );
    let (status, _) = call(
        &app,
        post(
            &format!("/api/v1/tags/{house_id}/items"),
            Some(&viewer),
            json!({"add": [seed.show]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(&app, put(&grants, Some(&admin), json!({"grants": []}))).await;
    assert_eq!(
        (status, body["grants"].clone()),
        (StatusCode::OK, json!([]))
    );
    let (status, _) = call(
        &app,
        post(
            &format!("/api/v1/tags/{house_id}/items"),
            Some(&viewer),
            json!({"remove": [seed.show]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// §4: the grid filter, `tag:` search, saved rows, Home rows, and a delete
/// that is refused while a row uses the tag.
#[tokio::test]
async fn tags_filter_the_grid_drive_search_and_fill_home_rows() {
    let state = test_state_without_router();
    let app = router(state.clone());
    let seed = seed_content(&state).await;
    let admin = setup_admin(&app).await;
    let (_, house) = call(
        &app,
        post(
            "/api/v1/tags",
            Some(&admin),
            json!({"name": "date night", "scope": "household"}),
        ),
    )
    .await;
    let tag = house["id"].as_i64().expect("id");
    call(
        &app,
        post(
            &format!("/api/v1/tags/{tag}/items"),
            Some(&admin),
            json!({"add": [seed.movie]}),
        ),
    )
    .await;

    let (status, grid) = call(
        &app,
        get(
            &format!("/api/v1/libraries/{}/items?tags={tag}", seed.lib),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{grid}");
    assert_eq!(grid["total"], 1, "{grid}");
    assert_eq!(grid["items"][0]["id"], seed.movie, "{grid}");
    let (_, grid) = call(
        &app,
        get(
            &format!("/api/v1/libraries/{}/items?not_tags={tag}", seed.lib),
            Some(&admin),
        ),
    )
    .await;
    assert!(
        grid["items"]
            .as_array()
            .expect("items")
            .iter()
            .all(|i| i["id"] != seed.movie),
        "{grid}"
    );
    let (_, plain) = call(
        &app,
        get(
            &format!("/api/v1/libraries/{}/items", seed.lib),
            Some(&admin),
        ),
    )
    .await;
    assert!(
        plain["total"].as_i64().expect("total") >= 2,
        "the unfiltered grid is unchanged: {plain}"
    );

    let (status, found) = call(
        &app,
        get("/api/v1/search?q=tag:%22date%20night%22", Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(
        found["results"].as_array().expect("results").len(),
        1,
        "{found}"
    );
    let (_, none) = call(&app, get("/api/v1/search?q=tag:nonexistent", Some(&admin))).await;
    assert_eq!(none["results"], json!([]));

    // No stored layout: Home is today's Home, then visible rows.
    let (_, layout) = call(&app, get("/api/v1/home/layout", Some(&admin))).await;
    assert_eq!(layout["source"], "builtin", "{layout}");
    let keys: Vec<&str> = layout["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|e| e["key"].as_str().expect("key"))
        .collect();
    assert_eq!(
        keys,
        plurx_core::curation::BUILTIN_HOME.to_vec(),
        "{layout}"
    );

    let (status, row) = call(
        &app,
        post("/api/v1/rows", Some(&admin), json!({"title": "Date night", "scope": "household", "spec": {"all_of": [{"tag": tag}]}})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{row}");
    let row_id = row["id"].as_i64().expect("id");
    let (_, home) = call(&app, get("/api/v1/home/rows", Some(&admin))).await;
    assert_eq!(home["rows"][row_id.to_string()]["total"], 1, "{home}");
    assert_eq!(
        home["layout"]
            .as_array()
            .expect("layout")
            .last()
            .expect("row")["key"],
        format!("row:{row_id}"),
        "{home}"
    );

    // Customize Home says which listed rows are empty and why; Home leaves
    // them out. A row on a tag nobody has applied names that tag.
    let (status, empty_tag) = call(
        &app,
        post("/api/v1/tags", Some(&admin), json!({"name": "gay-themed"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{empty_tag}");
    let empty_tag = empty_tag["id"].as_i64().expect("id");
    let (status, empty_row) = call(
        &app,
        post(
            "/api/v1/rows",
            Some(&admin),
            json!({"title": "Gay-Themed", "spec": {"all_of": [{"tag": empty_tag}]}}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{empty_row}");
    // The save answers with the same count, so the panel needs no re-read.
    assert_eq!(empty_row["matching"], 0, "{empty_row}");
    assert_eq!(empty_row["empty_tags"][0]["id"], empty_tag, "{empty_row}");
    let empty_row = empty_row["id"].as_i64().expect("id");
    let (_, layout) = call(&app, get("/api/v1/home/layout", Some(&admin))).await;
    let listed = |id: i64| {
        layout["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .find(|r| r["id"] == id)
            .cloned()
            .expect("row listed")
    };
    let full = listed(row_id);
    assert_eq!(full["matching"], 1, "{layout}");
    assert_eq!(full["empty_tags"], json!([]), "{layout}");
    assert_eq!(
        full["title"], "Date night",
        "row fields stay flat: {layout}"
    );
    let empty = listed(empty_row);
    assert_eq!(empty["matching"], 0, "{layout}");
    assert_eq!(
        empty["empty_tags"],
        json!([{"id": empty_tag, "name": "gay-themed", "editable": true}]),
        "{layout}"
    );
    let (_, home) = call(&app, get("/api/v1/home/rows", Some(&admin))).await;
    assert!(
        home["rows"].get(empty_row.to_string()).is_none(),
        "an empty row stays off Home: {home}"
    );
    for uri in [
        format!("/api/v1/rows/{empty_row}"),
        format!("/api/v1/tags/{empty_tag}"),
    ] {
        let (status, _) = call(&app, delete(&uri, Some(&admin))).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{uri}");
    }

    // Move the row first and hide Next up.
    let (status, _) = call(
        &app,
        put("/api/v1/home/layout", Some(&admin), json!({"entries": [{"key": format!("row:{row_id}")}, {"key": "next_up", "hidden": true}]})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, home) = call(&app, get("/api/v1/home/rows", Some(&admin))).await;
    let keys: Vec<&str> = home["layout"]
        .as_array()
        .expect("layout")
        .iter()
        .map(|e| e["key"].as_str().expect("key"))
        .collect();
    assert_eq!(keys[0], format!("row:{row_id}"), "{home}");
    assert!(!keys.contains(&"next_up"), "{home}");
    let (status, _) = call(
        &app,
        put(
            "/api/v1/home/layout",
            Some(&admin),
            json!({"entries": [{"key": "bogus"}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Deleting a tag a row uses is refused with the row named; archive is fine.
    let (status, body) = call(
        &app,
        delete_req(&format!("/api/v1/tags/{tag}"), Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("Date night"), "{body}");
    // Forcing it leaves the row alone: its condition now matches nothing, so
    // it leaves Home instead of widening to everything.
    let (status, _) = call(
        &app,
        delete_req(&format!("/api/v1/tags/{tag}?force=1"), Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, rows) = call(&app, get("/api/v1/rows", Some(&admin))).await;
    assert_eq!(rows["rows"].as_array().expect("rows").len(), 1, "{rows}");
    let (_, home) = call(&app, get("/api/v1/home/rows", Some(&admin))).await;
    assert!(home["rows"].get(row_id.to_string()).is_none(), "{home}");
}

#[tokio::test]
async fn tagged_video_inside_a_folder_appears_in_its_reordered_home_row() {
    let state = test_state_without_router();
    let app = router(state.clone());
    let seed = seed_home(&state).await;
    let admin = setup_admin(&app).await;
    let (status, tag) = call(
        &app,
        post("/api/v1/tags", Some(&admin), json!({"name": "Trips"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{tag}");
    let tag = tag["id"].as_i64().expect("tag id");

    let path = format!("/api/v1/items/{}/tags", seed.video);
    let (status, tags) = call(&app, put(&path, Some(&admin), json!({"tag_ids": [tag]}))).await;
    assert_eq!(status, StatusCode::OK, "{tags}");
    assert_eq!(tags["tags"][0]["id"], tag, "{tags}");

    let (status, grid) = call(
        &app,
        get(
            &format!("/api/v1/libraries/{}/items?tags={tag}", seed.lib),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{grid}");
    assert_eq!(grid["total"], 0, "{grid}");

    let spec = json!({
        "all_of": [{"tag": tag}],
        "sort": "recently_tagged",
        "unwatched": "first",
    });
    let (status, preview) = call(
        &app,
        post("/api/v1/rows/preview", Some(&admin), json!({"spec": spec})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["total"], 1, "{preview}");

    let (status, row) = call(
        &app,
        post(
            "/api/v1/rows",
            Some(&admin),
            json!({"title": "Trips", "spec": spec}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{row}");
    let id = row["id"].as_i64().expect("row id");
    let key = format!("row:{id}");
    let (status, _) = call(
        &app,
        put(
            "/api/v1/home/layout",
            Some(&admin),
            json!({"entries": [{"key": key}, {"key": "next_up", "hidden": true}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, home) = call(&app, get("/api/v1/home/rows", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{home}");
    assert_eq!(home["layout"][0]["key"], key, "{home}");
    let layout = home["layout"].as_array().expect("layout");
    assert_eq!(layout.iter().filter(|entry| entry["key"] == key).count(), 1);
    assert!(layout.iter().all(|entry| entry["key"] != "next_up"));
    assert_eq!(
        home["rows"][id.to_string()]["items"][0]["id"],
        seed.video,
        "{home}"
    );
}

/// §2.3: nothing outside the native API reads curation, so a tag cannot
/// reach Jellyfin, Plex or a shared-library receiver.
#[test]
fn compatibility_and_federation_dtos_never_read_curation() {
    for (name, source) in [
        ("jellyfin.rs", include_str!("jellyfin.rs")),
        ("plex.rs", include_str!("plex.rs")),
        ("shared_library.rs", include_str!("shared_library.rs")),
    ] {
        for needle in ["curation", "item_tag_ids", "visible_tags", "rule_items"] {
            assert!(!source.contains(needle), "{name} must not read {needle}");
        }
    }
}

/// Re-evaluate M7: reanalyze's sibling for a title's recorded M7 outcome.
/// Admin-only, 404 for an item that is not there, a count of the outcomes it
/// forgot, and a plain 409 on a server with no M7 experiment directory rather
/// than an action that silently does nothing.
#[tokio::test]
async fn reevaluate_m7_is_admin_only_and_says_when_m7_is_not_configured() {
    let (_, state) = test_state();
    let app = router(state.clone());
    let admin = setup_admin(&app).await;
    let s = seed_content(&state).await;
    let path = format!("/api/v1/items/{}/m7/reevaluate", s.ep);
    assert_eq!(
        call(&app, post(&path, None, json!({}))).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &app,
            post(
                "/api/v1/items/999999/m7/reevaluate",
                Some(&admin),
                json!({})
            )
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let (status, body) = call(&app, post(&path, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "M7 is not configured on this server");

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        // Give the otherwise unconfigured fixture the directory a daemon derives.
        assert!(state.m7_experiment_dir.is_none());
        let mut state = state;
        state.m7_experiment_dir = Some(crate::test_temp_path(format!(
            "plurx-m7-{}",
            uuid::Uuid::new_v4()
        )));
        let app = router(state);
        let (status, report) = call(&app, post(&path, Some(&admin), json!({}))).await;
        assert_eq!(status, StatusCode::OK, "body: {report:?}");
        assert_eq!(report["cleared"], 0, "the seeded title has no M7 record");
    }
}

// ---- personal access tokens and the Access tokens card ---------------
//
// A personal access token is what Settings → Integrations hands a script or
// a development session instead of a sign-in obtained with curl. The claims
// asserted here are the ones that make a long-lived bearer acceptable: it
// opens what its account opens, a token cannot mint a token, and revoke,
// the end date and a password change each end it.

async fn me_id(app: &Router, token: &str) -> i64 {
    let (status, me) = call(app, get("/api/v1/me", Some(token))).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    me["id"].as_i64().expect("id")
}

async fn mint_pat(app: &Router, token: &str, password: &str, body: Value) -> (StatusCode, Value) {
    let mut body = body;
    body["password"] = json!(password);
    call(app, post("/api/v1/me/access-tokens", Some(token), body)).await
}

#[tokio::test]
async fn a_settings_minted_personal_access_token_opens_admin_routes_until_revoked() {
    let app = test_app();
    let admin = setup_admin(&app).await;

    // The password is checked, and a wrong one is a 403 so the browser's
    // own sign-in is not treated as ended.
    let (status, body) = mint_pat(&app, &admin, "not-it", json!({"name":"laptop"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "password_incorrect");
    let (status, body) = mint_pat(&app, &admin, "supersecret", json!({"name":"  "})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, issued) = mint_pat(&app, &admin, "supersecret", json!({"name":"laptop"})).await;
    assert_eq!(status, StatusCode::OK, "{issued}");
    let secret = issued["secret"].as_str().expect("secret").to_owned();
    assert!(secret.starts_with("plt_"), "{secret}");
    let fingerprint = issued["token"]["fingerprint"]
        .as_str()
        .expect("fp")
        .to_owned();
    assert_eq!(fingerprint, plurx_core::auth::hash_token(&secret)[..8]);
    // Ninety days unless chosen otherwise.
    let ends = issued["token"]["expires_at"].as_i64().expect("default end");
    let now = users::unix_now();
    assert!(
        (now + 89 * 86_400..=now + 91 * 86_400).contains(&ends),
        "{ends}"
    );

    // It is the account: an administrator route opens.
    let (status, body) = call(&app, get("/api/v1/users", Some(&secret))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(&app, get("/api/v1/access-tokens", Some(&secret))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["personal_access_tokens"][0]["name"], "laptop");
    assert_eq!(body["personal_access_tokens"][0]["username"], "paul");
    assert!(
        !body.to_string().contains(&secret),
        "the list handed a secret back"
    );

    // A token cannot beget a token, nor give itself a new secret.
    let (status, body) = mint_pat(&app, &secret, "supersecret", json!({"name":"x"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "interactive_sign_in_required");
    let (status, body) = call(
        &app,
        post(
            &format!("/api/v1/me/access-tokens/{fingerprint}/replace"),
            Some(&secret),
            json!({"password":"supersecret"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    // Nor start a playback handoff, which belongs to a sign-in.
    let (status, body) = call(
        &app,
        post(
            "/api/v1/playback-handoffs",
            Some(&secret),
            json!({"file_id":1}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "interactive_sign_in_required");

    // A token cannot rename or re-date itself, least of all make itself
    // last forever.
    let uri = format!("/api/v1/me/access-tokens/{fingerprint}");
    let (status, body) = call(&app, patch(&uri, Some(&secret), json!({"expires_at":null}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "interactive_sign_in_required");
    // Shortening needs no password; lasting longer ("never") needs it.
    let (status, body) = call(
        &app,
        patch(&uri, Some(&admin), json!({"expires_at":ends - 86_400})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(&app, patch(&uri, Some(&admin), json!({"expires_at":null}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "password_required");
    let (status, body) = call(
        &app,
        patch(
            &uri,
            Some(&admin),
            json!({"expires_at":null,"password":"wrong-one"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "password_incorrect");
    // Rename and "never" are explicit choices.
    let (status, body) = call(
        &app,
        patch(
            &uri,
            Some(&admin),
            json!({"name":"build box","expires_at":null,"password":"supersecret"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "build box");
    assert!(body["expires_at"].is_null(), "{body}");

    let (status, body) = call(
        &app,
        delete_req(
            &format!("/api/v1/me/access-tokens/{fingerprint}"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        call(&app, get("/api/v1/users", Some(&secret))).await.0,
        StatusCode::UNAUTHORIZED,
        "a revoked token still opened an admin route"
    );
    let (_, listed) = call(&app, get("/api/v1/me/access-tokens", Some(&admin))).await;
    assert_eq!(listed, json!([]));
}

#[tokio::test]
async fn a_personal_access_token_ends_at_its_date_with_the_password_and_its_role() {
    let (app, state, _fixture) = test_app_with_fixture_store();
    let admin = setup_admin(&app).await;
    let paul = me_id(&app, &admin).await;

    let (_, dated) = mint_pat(&app, &admin, "supersecret", json!({"name":"dated"})).await;
    let dated_secret = dated["secret"].as_str().expect("secret").to_owned();
    let (_, kept) = mint_pat(&app, &admin, "supersecret", json!({"name":"kept"})).await;
    let kept_secret = kept["secret"].as_str().expect("secret").to_owned();

    // The route refuses an end in the past; the store does not, which is
    // how the end date is reached here without waiting for it.
    let (status, _) = call(
        &app,
        patch(
            &format!(
                "/api/v1/me/access-tokens/{}",
                dated["token"]["fingerprint"].as_str().expect("fp")
            ),
            Some(&admin),
            json!({"expires_at": users::unix_now() - 5}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    state
        .store
        .personal_access_token_update(
            paul,
            dated["token"]["fingerprint"].as_str().expect("fp"),
            None,
            Some(Some(users::unix_now() - 5)),
        )
        .await
        .expect("end it");
    assert_eq!(
        call(&app, get("/api/v1/users", Some(&dated_secret)))
            .await
            .0,
        StatusCode::UNAUTHORIZED,
        "a token past its end date still opened an admin route"
    );
    let (_, listed) = call(&app, get("/api/v1/me/access-tokens", Some(&admin))).await;
    let dated_row = listed
        .as_array()
        .expect("list")
        .iter()
        .find(|row| row["name"] == "dated")
        .expect("dated row");
    assert_eq!(dated_row["expired"], true);

    // A demoted account's token keeps working as that account, without
    // the administrator routes: the role is read with the token.
    let (status, ops) = call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({"username":"ops","password":"longenough","is_admin":true}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ops}");
    let ops_id = ops["id"].as_i64().expect("ops id");
    let (status, ops_login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({"username":"ops","password":"longenough"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ops_login}");
    let ops_token = ops_login["token"].as_str().expect("token").to_owned();
    let (status, ops_pat) =
        mint_pat(&app, &ops_token, "longenough", json!({"name":"ops script"})).await;
    assert_eq!(status, StatusCode::OK, "{ops_pat}");
    let ops_secret = ops_pat["secret"].as_str().expect("secret").to_owned();
    assert_eq!(
        call(&app, get("/api/v1/users", Some(&ops_secret))).await.0,
        StatusCode::OK
    );
    let (status, body) = call(
        &app,
        put(
            &format!("/api/v1/users/{ops_id}"),
            Some(&admin),
            json!({"is_admin":false}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        call(&app, get("/api/v1/users", Some(&ops_secret))).await.0,
        StatusCode::FORBIDDEN,
        "a demoted account's token kept the administrator routes"
    );
    assert_eq!(
        call(&app, get("/api/v1/me", Some(&ops_secret))).await.0,
        StatusCode::OK
    );

    // An administrator can revoke anyone's token, through the same fence.
    let (status, body) = call(
        &app,
        delete_req(
            &format!(
                "/api/v1/users/{ops_id}/access-tokens/{}",
                ops_pat["token"]["fingerprint"].as_str().expect("fp")
            ),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        call(&app, get("/api/v1/me", Some(&ops_secret))).await.0,
        StatusCode::UNAUTHORIZED
    );

    // A password change ends every token the account made.
    assert_eq!(
        call(&app, get("/api/v1/users", Some(&kept_secret))).await.0,
        StatusCode::OK
    );
    let (status, body) = call(
        &app,
        put(
            &format!("/api/v1/users/{paul}"),
            Some(&admin),
            json!({"password":"a-new-secret"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        call(&app, get("/api/v1/users", Some(&kept_secret))).await.0,
        StatusCode::UNAUTHORIZED,
        "a token outlived its account's password"
    );
    let (status, login) = call(
        &app,
        post(
            "/api/v1/auth/login",
            None,
            json!({"username":"paul","password":"a-new-secret"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{login}");
    let fresh = login["token"].as_str().expect("token").to_owned();
    let (_, listed) = call(&app, get("/api/v1/me/access-tokens", Some(&fresh))).await;
    assert_eq!(listed, json!([]), "ended tokens are not listed");
}

#[tokio::test]
async fn a_personal_access_token_secret_can_be_replaced_once_with_the_password() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let (_, issued) = mint_pat(
        &app,
        &admin,
        "supersecret",
        json!({"name":"ci","expires_at":null}),
    )
    .await;
    let old = issued["secret"].as_str().expect("secret").to_owned();
    let fingerprint = issued["token"]["fingerprint"].as_str().expect("fp");
    let uri = format!("/api/v1/me/access-tokens/{fingerprint}/replace");
    let (status, _) = call(&app, post(&uri, Some(&admin), json!({"password":"no"}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, replaced) = call(
        &app,
        post(&uri, Some(&admin), json!({"password":"supersecret"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{replaced}");
    let new = replaced["secret"].as_str().expect("secret");
    assert_eq!(replaced["token"]["name"], "ci");
    assert!(replaced["token"]["expires_at"].is_null());
    assert_eq!(
        call(&app, get("/api/v1/me", Some(&old))).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, get("/api/v1/me", Some(new))).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn an_api_key_is_renamed_rescoped_disabled_dated_and_replaced_in_place() {
    let (app, state, _fixture) = test_app_with_fixture_store();
    let admin = setup_admin(&app).await;
    let key = scan_key(&app, &admin, json!(["status:read"])).await;
    let (_, listed) = call(&app, get("/api/v1/keys", Some(&admin))).await;
    let id = listed[0]["id"].as_i64().expect("id");
    assert!(listed[0]["expires_at"].is_null());
    let body = json!({ "path": "/definitely/not/a/library/root" });
    let uri = format!("/api/v1/keys/{id}");

    // status:read only: the key is real, the scope is missing.
    assert_eq!(
        call(&app, post("/api/v1/scan", Some(&key), body.clone()))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, edited) = call(
        &app,
        patch(
            &uri,
            Some(&admin),
            json!({"name":"sonarr","scopes":["scan:trigger"]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!(edited["name"], "sonarr");
    assert_eq!(edited["scopes"], json!(["scan:trigger"]));
    assert_ne!(
        call(&app, post("/api/v1/scan", Some(&key), body.clone()))
            .await
            .0,
        StatusCode::FORBIDDEN,
        "the new scope did not take"
    );
    let (status, _) = call(&app, patch(&uri, Some(&admin), json!({"scopes":["nope"]}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // A key is not a user: it cannot edit keys.
    assert_eq!(
        call(&app, patch(&uri, Some(&key), json!({"name":"x"})))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );

    // Disabled, then enabled again.
    call(&app, patch(&uri, Some(&admin), json!({"disabled":true}))).await;
    assert_eq!(
        call(&app, post("/api/v1/scan", Some(&key), body.clone()))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let (_, edited) = call(&app, patch(&uri, Some(&admin), json!({"disabled":false}))).await;
    assert_eq!(edited["disabled"], false);

    // An end date is listed and enforced.
    let soon = users::unix_now() + 3_600;
    let (_, edited) = call(&app, patch(&uri, Some(&admin), json!({"expires_at":soon}))).await;
    assert_eq!(edited["expires_at"].as_i64(), Some(soon));
    state
        .store
        .api_key_update(
            id,
            plurx_core::store::access_tokens::ApiKeyUpdate {
                expires_at: Some(Some(users::unix_now() - 1)),
                ..Default::default()
            },
        )
        .await
        .expect("end the key");
    assert_eq!(
        call(&app, post("/api/v1/scan", Some(&key), body.clone()))
            .await
            .0,
        StatusCode::UNAUTHORIZED,
        "an ended key still opened a key route"
    );
    let (_, edited) = call(&app, patch(&uri, Some(&admin), json!({"expires_at":null}))).await;
    assert!(edited["expires_at"].is_null());
    assert_ne!(
        call(&app, post("/api/v1/scan", Some(&key), body.clone()))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );

    // A new secret: the old one stops, the key keeps its name and scopes.
    let (status, replaced) = call(
        &app,
        post(&format!("{uri}/replace"), Some(&admin), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{replaced}");
    let new = replaced["key_secret"].as_str().expect("secret");
    assert!(new.starts_with("plx_"));
    assert_eq!(replaced["name"], "sonarr");
    assert_eq!(
        call(&app, post("/api/v1/scan", Some(&key), body.clone()))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_ne!(
        call(&app, post("/api/v1/scan", Some(new), body)).await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn the_access_tokens_overview_lists_every_kind_and_marks_the_callers_sign_in() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    // The idle sign-out is on by default once its clock has started.
    users::start_token_expiry_clock(state.store.as_ref(), users::unix_now())
        .await
        .expect("start the clock");
    let tv = login_device(&app, "Living room").await;
    scan_key(&app, &admin, json!(["scan:trigger"])).await;
    mint_pat(&app, &admin, "supersecret", json!({"name":"laptop"})).await;
    let (status, client) = call(
        &app,
        post(
            "/api/v1/delegation/clients",
            Some(&admin),
            json!({"name":"Curator","redirect":"https://curator.example/api/v1/auth/cinema/callback"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{client}");
    let client_id = client["client"]["id"]
        .as_str()
        .expect("client id")
        .to_owned();

    // Administrators only.
    assert_eq!(
        call(&app, get("/api/v1/access-tokens", None)).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, all) = call(&app, get("/api/v1/access-tokens", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{all}");
    let mine = plurx_core::auth::hash_token(&admin)[..8].to_owned();
    assert_eq!(all["current"], mine);
    let sign_ins = all["sign_ins"].as_array().expect("sign-ins");
    assert!(sign_ins.len() >= 2, "{all}");
    let own = sign_ins
        .iter()
        .find(|row| row["current"] == true)
        .expect("the caller's own sign-in is marked");
    assert_eq!(own["fingerprint"], mine);
    assert_eq!(own["username"], "paul");
    assert_eq!(own["is_admin"], true);
    assert_eq!(own["kind"], "sign_in");
    let tv_row = sign_ins
        .iter()
        .find(|row| row["device"] == "Living room")
        .expect("tv row");
    assert_eq!(tv_row["current"], false);
    assert_eq!(
        tv_row["fingerprint"],
        plurx_core::auth::hash_token(&tv)[..8]
    );
    assert!(tv_row["ends_at"].as_i64().is_some(), "{tv_row}");
    assert_eq!(all["sign_in_idle_days"], 90);
    assert_eq!(all["personal_access_tokens"][0]["name"], "laptop");
    assert_eq!(all["api_keys"][0]["scopes"], json!(["scan:trigger"]));
    assert_eq!(all["app_connections"][0]["id"], client_id.as_str());
    assert_eq!(all["app_connections"][0]["people"], 0);
    // Not a cluster: nothing to join, said as such.
    assert!(all["join_tokens"].is_null(), "{all}");
    assert!(!all.to_string().contains(&admin), "a secret was listed");

    // App connections: rename and a new client secret.
    let (status, body) = call(
        &app,
        patch(
            &format!("/api/v1/delegation/clients/{client_id}"),
            Some(&admin),
            json!({"name":"Curator (home)"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(
        &app,
        post(
            &format!("/api/v1/delegation/clients/{client_id}/secret"),
            Some(&admin),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["client"]["name"], "Curator (home)");
    assert!(body["clientSecret"].as_str().is_some_and(|s| s.len() == 64));
    let (status, _) = call(
        &app,
        patch(
            "/api/v1/delegation/clients/nope",
            Some(&admin),
            json!({"name":"x"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Join tokens on a server that is not a cluster: an empty list, and
    // nothing to revoke.
    let (status, body) = call(&app, get("/api/v1/cluster/join-tokens", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!([]));
    assert_eq!(
        call(
            &app,
            delete_req("/api/v1/cluster/join-tokens/abcdef12", Some(&admin))
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn a_personal_access_token_never_becomes_a_cached_admin_proof() {
    let (app, state, _fixture) = test_app_with_fixture_store();
    let admin = setup_admin(&app).await;
    let paul = me_id(&app, &admin).await;
    state
        .cache_only_admin_proofs
        .set_cluster_revocation_capability_ready(true);
    let (_, issued) = mint_pat(&app, &admin, "supersecret", json!({"name":"ops"})).await;
    let secret = issued["secret"].as_str().expect("secret").to_owned();
    let fingerprint = issued["token"]["fingerprint"]
        .as_str()
        .expect("fp")
        .to_owned();

    // Used on ordinary admin routes and on the recovery read: authorized.
    assert_eq!(
        call(&app, get("/api/v1/users", Some(&secret))).await.0,
        StatusCode::OK
    );
    let (status, body) = call(&app, get("/api/v1/cluster/status", Some(&secret))).await;
    assert_ne!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_ne!(status, StatusCode::FORBIDDEN, "{body}");

    // Its end date passes: the recovery read refuses it at once, because no
    // cached proof of it exists to keep answering.
    state
        .store
        .personal_access_token_update(paul, &fingerprint, None, Some(Some(users::unix_now() - 1)))
        .await
        .expect("end it");
    let (status, body) = call(&app, get("/api/v1/cluster/status", Some(&secret))).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "an ended token answered from a cache: {body}"
    );
}

#[tokio::test]
async fn a_personal_access_token_mints_no_credential_and_stays_out_of_urls() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let (_, issued) = mint_pat(&app, &admin, "supersecret", json!({"name":"script"})).await;
    let secret = issued["secret"].as_str().expect("secret").to_owned();

    for (uri, body) in [
        (
            "/api/v1/keys",
            json!({"name":"k","scopes":["scan:trigger"]}),
        ),
        (
            "/api/v1/delegation/clients",
            json!({"name":"c","redirect":"https://c.example/api/v1/auth/cinema/callback"}),
        ),
        ("/api/v1/cluster/join-tokens", json!({})),
        ("/api/v1/cluster/learner-join-tokens", json!({})),
    ] {
        let (status, answer) = call(&app, post(uri, Some(&secret), body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {answer}");
        assert_eq!(answer["code"], "interactive_sign_in_required", "{uri}");
    }
    // The same requests from a sign-in still mint (the key route stands for
    // them all here).
    let (status, _) = call(
        &app,
        post(
            "/api/v1/keys",
            Some(&admin),
            json!({"name":"k","scopes":["scan:trigger"]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Never in a URL: the query carrier ignores it, so the request has no
    // credential at all.
    assert_eq!(
        call(&app, get(&format!("/api/v1/me?token={secret}"), None))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, get("/api/v1/me", Some(&secret))).await.0,
        StatusCode::OK
    );

    // Signing out with it is refused before anything happens, and it keeps
    // working until revoked where it is managed.
    let (status, body) = call(&app, post("/api/v1/auth/logout", Some(&secret), json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "personal_access_token");
    assert_eq!(
        call(&app, get("/api/v1/me", Some(&secret))).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, get("/api/v1/me", Some(&admin))).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn an_api_key_is_made_with_its_end_date_in_one_request() {
    let app = test_app();
    let admin = setup_admin(&app).await;
    let ends = users::unix_now() + 30 * 86_400;
    let (status, made) = call(
        &app,
        post(
            "/api/v1/keys",
            Some(&admin),
            json!({"name":"ha","scopes":["playback:read"],"expires_at":ends}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{made}");
    assert_eq!(made["expires_at"].as_i64(), Some(ends));
    let (_, listed) = call(&app, get("/api/v1/keys", Some(&admin))).await;
    assert_eq!(listed[0]["expires_at"].as_i64(), Some(ends));
    let (status, _) = call(
        &app,
        post(
            "/api/v1/keys",
            Some(&admin),
            json!({"name":"ha","scopes":["playback:read"],"expires_at":users::unix_now() - 5}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, listed) = call(&app, get("/api/v1/keys", Some(&admin))).await;
    assert_eq!(
        listed.as_array().map(Vec::len),
        Some(1),
        "a refused key was not created"
    );
}

// ---------------------------------------------------------------------------
// Binge plans (docs/features/PIPELINE-CONTRACT-BINGE.md)
// ---------------------------------------------------------------------------

/// A Curator webhook fake for binge: plans and per-show reads name `wire`
/// (and someone this server does not know) as members and requester, with
/// an issuer, so a route that let a wire id through would show it. With
/// `supported` false it answers like a Curator without binge plans.
async fn binge_curator(
    wire: String,
    supported: bool,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) {
    use axum::routing::post as axpost;
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = seen.clone();
    let router = axum::Router::new().route(
        "/api/v1/webhooks/plurx",
        axpost(move |axum::Json(body): axum::Json<Value>| {
            let sink = sink.clone();
            let wire = wire.clone();
            async move {
                sink.lock().expect("lock").push(body.clone());
                let answer = if !supported {
                    json!({"matched": false})
                } else if body.get("kind").is_some() {
                    json!({"matched": true, "plan_id": 41, "state": "active",
                           "issuer": "curator-issuer",
                           "requested_by": {"user_id": wire, "user": "paul"},
                           "members": [{"user_id": wire, "state": "active"},
                                       {"user_id": "someone-elsewhere", "state": "active"}],
                           "waiting_for": [wire]})
                } else {
                    json!({"plans": [{"plan_id": 41, "tmdb": 95_396,
                                      "requested_by": {"user_id": wire}}],
                           "plan_shows": [{"plan_id": 41, "tmdb": 95_396}]})
                };
                axum::Json(answer)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (format!("http://{addr}"), seen)
}

/// A user created by the admin and signed in: `(id, token)`.
async fn binge_user(app: &Router, state: &AppState, admin: &str, name: &str) -> (i64, String) {
    let (status, body) = call(
        app,
        post(
            "/api/v1/users",
            Some(admin),
            json!({"username": name, "password": "longenough"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, login) = call(
        app,
        post(
            "/api/v1/auth/login",
            None,
            json!({"username": name, "password": "longenough"}),
        ),
    )
    .await;
    let id = state
        .store
        .get_user_by_username(name)
        .await
        .expect("user")
        .expect("created")
        .id;
    (id, login["token"].as_str().expect("token").to_owned())
}

async fn binge_wire(state: &AppState, user: i64) -> String {
    state
        .store
        .jellyfin_entity_ids(plurx_core::store::JellyfinEntityKind::User, &[user])
        .await
        .expect("wire")
        .pop()
        .expect("allocated")
        .wire_id
}

/// Off until Curator is paired, and while it has no binge plans: reads say
/// why with 200, writes answer 409 with the same reason; no token is 401.
#[tokio::test]
async fn binge_routes_say_why_plans_are_off() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    let show = format!("/api/v1/binge/shows/{}", seed.show);

    let (status, _) = call(&app, get("/api/v1/binge", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    for uri in ["/api/v1/binge", "/api/v1/binge/invitations", show.as_str()] {
        let (status, body) = call(&app, get(uri, Some(&admin))).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        assert_eq!(
            body,
            json!({"supported": false, "reason": "no_curator"}),
            "{uri}"
        );
    }
    let (status, body) = call(&app, post(&format!("{show}/join"), Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "no_curator", "{body}");

    let (base, _) = binge_curator(String::new(), false).await;
    pair_curator(&app, &admin, &base).await;
    let (status, body) = call(&app, get("/api/v1/binge", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["reason"], "unsupported", "{body}");
    let (status, body) = call(
        &app,
        post(&format!("{show}/start"), Some(&admin), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "unsupported", "{body}");
}

/// Withdrawing consent never waits for Curator: leave and taking a skip
/// back answer while Curator is unpaired, unreachable or without binge
/// plans, where start still answers 409 or 502.
#[tokio::test]
async fn binge_consent_withdrawals_never_wait_for_curator() {
    use plurx_core::store::binge::{BingeEpisode, BingePlanShow};
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    state
        .store
        .apply_metadata(
            seed.show,
            &plurx_core::domain::MetadataPatch {
                tmdb_id: Some(95_396),
                ..Default::default()
            },
        )
        .await
        .expect("tmdb");
    let paul = state
        .store
        .get_user_by_username("paul")
        .await
        .expect("paul")
        .expect("admin")
        .id;
    binge_wire(&state, paul).await;
    state
        .store
        .replace_plan_shows(
            &[BingePlanShow {
                plan_id: 41,
                tmdb: Some(95_396),
                imdb: None,
                requested_by: None,
            }],
            10,
        )
        .await
        .expect("mirror");
    let show = format!("/api/v1/binge/shows/{}", seed.show);
    let skip = format!("/api/v1/binge/episodes/{}/skip", seed.ep);
    let from = BingeEpisode {
        season: 1,
        episode: 1,
    };

    let (unsupported, _) = binge_curator(String::new(), false).await;
    for (curator, start_status, start_code) in [
        (None, StatusCode::CONFLICT, "no_curator"),
        (
            Some("http://127.0.0.1:1".to_owned()),
            StatusCode::BAD_GATEWAY,
            "curator_unreachable",
        ),
        (Some(unsupported), StatusCode::CONFLICT, "unsupported"),
    ] {
        if let Some(curator) = &curator {
            pair_curator(&app, &admin, curator).await;
        }
        let (status, body) = call(
            &app,
            post(&format!("{show}/start"), Some(&admin), json!({})),
        )
        .await;
        assert_eq!(status, start_status, "{curator:?}: {body}");
        assert_eq!(body["code"], start_code, "{curator:?}: {body}");
        assert!(state
            .store
            .binge_member_activate(41, paul, from, 20)
            .await
            .expect("member"));
        let (status, body) = call(&app, delete(&skip, Some(&admin))).await;
        assert_eq!(status, StatusCode::OK, "{curator:?}: {body}");
        let (status, body) = call(
            &app,
            post(&format!("{show}/leave"), Some(&admin), json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{curator:?}: {body}");
        assert_eq!(body["left"], true, "{curator:?}: {body}");
        assert!(state
            .store
            .binge_members(41)
            .await
            .expect("members")
            .is_empty());
    }
}

/// Every binge route end to end: start with invitations (a missing invitee
/// is the uniform 404), the plan opening, accept, join, skip and unskip,
/// leave, end by the requester and by an admin, decline and withdraw; the
/// typed 403s and 409s; and no answer ever carries a wire id or the issuer,
/// with the requester shown only to the plan's members and admins.
#[tokio::test]
async fn binge_routes_start_join_skip_leave_and_end_without_wire_ids() {
    let (app, state) = test_app_with_state();
    let admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    state
        .store
        .apply_metadata(
            seed.show,
            &plurx_core::domain::MetadataPatch {
                tmdb_id: Some(95_396),
                ..Default::default()
            },
        )
        .await
        .expect("tmdb");
    let paul = state
        .store
        .get_user_by_username("paul")
        .await
        .expect("paul")
        .expect("admin")
        .id;
    let (bo, bo_token) = binge_user(&app, &state, &admin, "bo").await;
    let (cy, cy_token) = binge_user(&app, &state, &admin, "cy").await;
    let paul_wire = binge_wire(&state, paul).await;
    let bo_wire = binge_wire(&state, bo).await;
    binge_wire(&state, cy).await;
    let (base, _) = binge_curator(paul_wire.clone(), true).await;
    pair_curator(&app, &admin, &base).await;
    let show = format!("/api/v1/binge/shows/{}", seed.show);
    let skip = format!("/api/v1/binge/episodes/{}/skip", seed.ep);
    let mut bodies = Vec::new();
    let mut ask = |status: StatusCode, body: Value| {
        bodies.push(body.to_string());
        (status, body)
    };

    let (status, body) = ask_call(
        &app,
        &mut ask,
        post(
            &format!("{show}/start"),
            Some(&admin),
            json!({"invite": [bo, 99_999]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = ask_call(
        &app,
        &mut ask,
        post(
            &format!("{show}/start"),
            Some(&admin),
            json!({"from": {"season": 1, "episode": 1}, "invite": [bo, bo, paul]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["invitations"], 1, "{body}");
    let (status, body) = ask_call(
        &app,
        &mut ask,
        post(&format!("{show}/start"), Some(&admin), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "already_starting", "{body}");

    let (status, body) = ask_call(&app, &mut ask, get(&show, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["supported"], true, "{body}");
    assert_eq!(
        body["local"]["starting"].as_array().map(Vec::len),
        Some(1),
        "{body}"
    );
    assert_eq!(body["local"]["invited"][0]["invitee"], bo, "{body}");
    assert_eq!(
        body["requested_by"]["user_id"], paul,
        "admins see it: {body}"
    );
    assert_eq!(body["members"][1]["user_id"], Value::Null, "{body}");
    assert_eq!(body["waiting_for"], json!([paul]), "{body}");

    let (status, body) = ask_call(
        &app,
        &mut ask,
        get("/api/v1/binge/invitations", Some(&bo_token)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["received"][0]["inviter"], paul, "{body}");
    assert!(body["received"][0].get("invitee").is_none(), "{body}");
    let invitation = body["received"][0]["id"].as_str().expect("id").to_owned();
    let accept = format!("/api/v1/binge/invitations/{invitation}/accept");
    let (status, body) = ask_call(&app, &mut ask, post(&accept, Some(&bo_token), json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "no_open_plan", "{body}");

    // Curator took the start and opened plan 41; the poller sees it.
    for entry in state.store.due_watched(50).await.expect("claim") {
        let body: Value = serde_json::from_str(&entry.payload).expect("payload");
        assert_eq!(body["event"], "binge_start");
        state
            .store
            .settle_watched(&plurx_core::store::OutboxEntry {
                attempts: 1,
                status: "ok".into(),
                next_at: 0,
                ..entry
            })
            .await
            .expect("delivered");
    }
    let mirror = plurx_core::store::binge::BingePlanShow {
        plan_id: 41,
        tmdb: Some(95_396),
        imdb: None,
        requested_by: None,
    };
    state
        .store
        .replace_plan_shows(&[mirror], 100)
        .await
        .expect("mirror");
    state
        .store
        .binge_plan_set_requester(41, &paul_wire, 100)
        .await
        .expect("requester");
    state
        .store
        .binge_start_intents_resolve(41, &paul_wire, 100)
        .await
        .expect("resolve");

    let (status, body) = ask_call(
        &app,
        &mut ask,
        post(&format!("{show}/start"), Some(&cy_token), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "plan_exists", "{body}");
    let (status, body) = ask_call(&app, &mut ask, post(&accept, Some(&bo_token), json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["plan_id"], 41, "{body}");

    let (_, body) = ask_call(&app, &mut ask, get(&show, Some(&bo_token))).await;
    assert_eq!(
        body["requested_by"]["user_id"], paul,
        "a member sees it: {body}"
    );
    assert_eq!(body["local"]["asked"], json!([41]), "{body}");
    let (_, body) = ask_call(&app, &mut ask, get(&show, Some(&cy_token))).await;
    assert!(body.get("requested_by").is_none(), "{body}");

    for (uri, code) in [
        (format!("{show}/leave"), "not_a_member"),
        (format!("{show}/end"), "not_requester"),
        (skip.clone(), "not_a_member"),
    ] {
        let (status, body) = ask_call(&app, &mut ask, post(&uri, Some(&cy_token), json!({}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {body}");
        assert_eq!(body["code"], code, "{uri}: {body}");
    }
    let (status, body) = ask_call(
        &app,
        &mut ask,
        post(&format!("{show}/join"), Some(&cy_token), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["plan_id"], 41, "{body}");

    state
        .store
        .binge_member_activate(
            41,
            paul,
            plurx_core::store::binge::BingeEpisode {
                season: 1,
                episode: 1,
            },
            110,
        )
        .await
        .expect("active");
    let (status, body) = ask_call(&app, &mut ask, post(&skip, Some(&admin), json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["new"], true, "{body}");
    let (_, body) = ask_call(&app, &mut ask, post(&skip, Some(&admin), json!({}))).await;
    assert_eq!(body["new"], false, "{body}");
    let (status, body) = ask_call(&app, &mut ask, delete(&skip, Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["cleared"], true, "{body}");

    let (status, body) = ask_call(
        &app,
        &mut ask,
        post(&format!("{show}/end"), Some(&bo_token), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "not_requester", "{body}");
    let (status, body) = ask_call(
        &app,
        &mut ask,
        post(&format!("{show}/end"), Some(&admin), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // An admin who did not start it ends it as an admin.
    state
        .store
        .binge_plan_set_requester(41, &bo_wire, 120)
        .await
        .expect("requester");
    let (status, body) = ask_call(
        &app,
        &mut ask,
        post(&format!("{show}/end"), Some(&admin), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = ask_call(
        &app,
        &mut ask,
        post(&format!("{show}/leave"), Some(&bo_token), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["left"], true, "{body}");

    let (status, _) = ask_call(
        &app,
        &mut ask,
        delete("/api/v1/binge/invitations/nope", Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = ask_call(
        &app,
        &mut ask,
        post(
            "/api/v1/binge/invitations/nope/decline",
            Some(&bo_token),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = ask_call(&app, &mut ask, get("/api/v1/binge", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["plans"][0]["requested_by"]["user_id"], paul, "{body}");

    // A person's rows are claimed one at a time, in order.
    let mut events = Vec::new();
    loop {
        let due = state.store.due_watched(50).await.expect("claim");
        if due.is_empty() {
            break;
        }
        for entry in due {
            let body: Value = serde_json::from_str(&entry.payload).expect("payload");
            events.push((
                body["event"].as_str().unwrap_or_default().to_owned(),
                body.get("admin").cloned(),
            ));
            state
                .store
                .settle_watched(&plurx_core::store::OutboxEntry {
                    attempts: 1,
                    status: "ok".into(),
                    next_at: 0,
                    ..entry
                })
                .await
                .expect("delivered");
        }
    }
    events.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        events,
        vec![
            ("binge_end".to_owned(), None),
            ("binge_end".to_owned(), Some(json!(true))),
            ("binge_join".to_owned(), None),
            ("skipped".to_owned(), None),
        ],
        "bo left before any drain claimed the join: it went, and no leave"
    );
    for body in &bodies {
        assert!(!body.contains(&paul_wire), "{body}");
        assert!(!body.contains(&bo_wire), "{body}");
        assert!(!body.contains("someone-elsewhere"), "{body}");
        assert!(!body.contains("curator-issuer"), "{body}");
    }
}

/// `call`, keeping each answer for the wire-id check.
async fn ask_call(
    app: &Router,
    keep: &mut impl FnMut(StatusCode, Value) -> (StatusCode, Value),
    req: Request<Body>,
) -> (StatusCode, Value) {
    let (status, body) = call(app, req).await;
    keep(status, body)
}
