use super::super::{http_request_metrics, HttpRequestMetrics, MeasuredBody};
use super::*;
use crate::logbuf::{capture_for_test, LogBuffer};
use axum::body::{Body, Bytes};
use futures_util::StreamExt;
use std::sync::Arc;

const DEVICE: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 7));

/// A four-second piece in the body wrapper production puts it in.
fn four_second_piece(body: Body, len: u64) -> Body {
    let mut response = Response::new(body);
    note_playing_time(&mut response, Some(4_000), 1, 1);
    let mut response = mark(response, "session-secret", "seg00007.m4s");
    let mut watch = DeliveryWatch::begin(
        &mut response,
        Some(Device {
            address: DEVICE,
            peer: Some(DEVICE),
            link: None,
        }),
    )
    .expect("a watch");
    // Tests share a process, and must not use up each other's line.
    watch.lines = Box::leak(Box::default());
    let metrics: &'static HttpRequestMetrics = Box::leak(Box::default());
    Body::new(
        MeasuredBody::new(metrics, 0, response.into_body(), Some(len)).with_piece(Some(watch)),
    )
}

fn frames(count: usize) -> Body {
    Body::from_stream(futures_util::stream::iter(
        (0..count).map(|_| Ok::<_, std::io::Error>(Bytes::from_static(&[1; 1_000]))),
    ))
}

fn slow_lines(logs: &LogBuffer) -> Vec<String> {
    logs.tail("trace", 100)
        .into_iter()
        .map(|entry| entry.message)
        .filter(|message| message.contains("slower than it plays"))
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_piece_taken_slower_than_it_plays_names_the_device_and_its_speed() {
    let logs = Arc::new(LogBuffer::new(100));
    let _capture = capture_for_test(&logs);
    let mut body = four_second_piece(frames(5), 5_000).into_data_stream();
    for _ in 0..5 {
        body.next().await.expect("a frame").expect("bytes");
        tokio::time::advance(Duration::from_secs(1)).await;
    }
    drop(body);

    let lines = slow_lines(&logs);
    assert_eq!(lines.len(), 1, "{lines:?}");
    for expected in [
        "device=192.0.2.7",
        "object=seg00007.m4s",
        "complete=true",
        "delivered_bytes=5000",
        "allowed_ms=4000",
        "connection_ms=5000",
        "taken_kbps=8",
    ] {
        assert!(lines[0].contains(expected), "{expected} in {}", lines[0]);
    }
    assert!(!lines[0].contains("session-secret"), "{}", lines[0]);
}

#[tokio::test(start_paused = true)]
async fn a_piece_a_device_gave_up_on_after_it_should_have_played_is_logged() {
    let logs = Arc::new(LogBuffer::new(100));
    let _capture = capture_for_test(&logs);
    let mut body = four_second_piece(frames(5), 5_000).into_data_stream();
    body.next().await.expect("a frame").expect("bytes");
    tokio::time::advance(Duration::from_secs(9)).await;
    drop(body);

    let lines = slow_lines(&logs);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("complete=false"), "{}", lines[0]);
}

#[tokio::test(start_paused = true)]
async fn a_piece_in_time_or_held_up_by_the_server_is_not_blamed_on_the_device() {
    let logs = Arc::new(LogBuffer::new(100));
    let _capture = capture_for_test(&logs);

    let mut in_time = four_second_piece(frames(2), 2_000).into_data_stream();
    while in_time.next().await.is_some() {
        tokio::time::advance(Duration::from_secs(1)).await;
    }
    drop(in_time);

    // Storage answers after ten seconds; the device then takes it at once.
    let late = Body::from_stream(futures_util::stream::once(async {
        tokio::time::sleep(Duration::from_secs(10)).await;
        Ok::<_, std::io::Error>(Bytes::from_static(&[1; 1_000]))
    }));
    let mut late = four_second_piece(late, 1_000).into_data_stream();
    while late.next().await.is_some() {}
    drop(late);

    assert_eq!(slow_lines(&logs), Vec::<String>::new());
}

#[test]
fn a_range_is_allowed_its_share_of_the_segment_and_never_less_than_a_second() {
    let allowance = |segment_ms, len, total| {
        let mut response = Response::new(Body::empty());
        note_playing_time(&mut response, segment_ms, len, total);
        let mut response = mark(response, "s", "seg00001.m4s");
        DeliveryWatch::begin(
            &mut response,
            Some(Device {
                address: DEVICE,
                peer: None,
                link: None,
            }),
        )
        .expect("a watch")
        .allowance
    };
    assert_eq!(allowance(Some(8_000), 50, 100), Duration::from_secs(4));
    assert_eq!(allowance(Some(8_000), 1, 100), SHORTEST_ALLOWANCE);
    assert_eq!(allowance(None, 100, 100), UNKNOWN_PLAYING_TIME);
}

#[test]
fn an_error_answer_and_an_unmarked_response_are_not_watched() {
    let device = || {
        Some(Device {
            address: DEVICE,
            peer: None,
            link: None,
        })
    };
    let mut refused = Response::new(Body::empty());
    *refused.status_mut() = axum::http::StatusCode::NOT_FOUND;
    let mut refused = mark(refused, "s", "seg00001.m4s");
    assert!(DeliveryWatch::begin(&mut refused, device()).is_none());
    assert!(DeliveryWatch::begin(&mut Response::new(Body::empty()), device()).is_none());
}

#[test]
fn tcp_figures_cover_only_this_piece() {
    let opening = TcpSample {
        sent_segments: u32::MAX,
        resent_segments: 10,
        acked_bytes: 1_000_000,
        receiver_limited_us: 5_000_000,
        ..TcpSample::default()
    };
    let closing = TcpSample {
        rtt_us: 42_500,
        min_rtt_us: 3_000,
        delivery_rate: 125_000,
        congestion_window: 12,
        unsent_bytes: 77,
        sent_segments: 99,
        resent_segments: 35,
        acked_bytes: 2_000_000,
        receiver_limited_us: 7_500_000,
    };
    assert_eq!(
        TcpReport::between(Some(opening), closing, Duration::from_secs(8)),
        TcpReport {
            acknowledged_kbps: 1_000,
            delivery_kbps: 1_000,
            rtt_ms: 42.5,
            min_rtt_ms: 3.0,
            sent_segments: 100,
            resent_segments: 25,
            receiver_limited_ms: 2_500,
            unsent_bytes: 77,
            congestion_window: 12,
        }
    );
}

/// Production's own listener loop and request layer, with a device that stops
/// reading: the line carries the peer's address and, on Linux, the kernel's
/// account of why.
#[tokio::test]
async fn a_device_that_stops_reading_is_logged_from_its_real_connection() {
    const LEN: usize = 64 * 1024 * 1024;
    let logs = Arc::new(LogBuffer::new(100));
    let _capture = capture_for_test(&logs);
    let state = super::super::tests::test_state_without_router();
    let app = axum::Router::new()
        .route(
            "/piece",
            axum::routing::get(|| async {
                let chunk = Bytes::from(vec![1; 64 * 1024]);
                let mut response = Response::new(Body::from_stream(futures_util::stream::iter(
                    (0..LEN / chunk.len()).map(move |_| Ok::<_, std::io::Error>(chunk.clone())),
                )));
                response
                    .headers_mut()
                    .insert(axum::http::header::CONTENT_LENGTH, LEN.into());
                note_playing_time(&mut response, Some(1_000), 1, 1);
                mark(response, "s", "seg00001.m4s")
            }),
        )
        .layer(axum::middleware::from_fn_with_state(
            state,
            http_request_metrics,
        ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("address");
    let stop = tokio_util::sync::CancellationToken::new();
    let serving = tokio::spawn(crate::serve_http(
        listener,
        app,
        stop.clone().cancelled_owned(),
        crate::HTTP_TIMEOUTS,
    ));

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut device = tokio::net::TcpStream::connect(address)
        .await
        .expect("connect");
    device
        .write_all(b"GET /piece HTTP/1.1\r\nhost: plurx.test\r\nconnection: close\r\n\r\n")
        .await
        .expect("request");
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let mut received = Vec::new();
    device.read_to_end(&mut received).await.expect("response");
    assert!(received.len() > LEN);
    let head = String::from_utf8_lossy(&received[..512]).to_lowercase();
    assert!(!head.contains("x-plurx-playing-time-ms"), "{head}");
    stop.cancel();
    serving.await.expect("server task").expect("server");

    let lines = slow_lines(&logs);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("device=127.0.0.1"), "{}", lines[0]);
    assert!(lines[0].contains("complete=true"), "{}", lines[0]);
    #[cfg(target_os = "linux")]
    {
        let stopped: u64 = lines[0]
            .split_whitespace()
            .find_map(|field| field.strip_prefix("receive_window_limited_ms="))
            .expect("the kernel's figure")
            .parse()
            .expect("milliseconds");
        assert!(stopped >= 1_000, "{}", lines[0]);
    }
}
