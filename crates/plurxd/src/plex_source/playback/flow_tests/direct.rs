//! T3b-3a and T6 slice C: a Plex direct play, end to end through the public
//! router. Plex's decision names the part; `{file_base}/direct` proxies its
//! bytes in Local's exact range shape, read from Plex as bounded closed
//! sub-ranges. The fake answers as the T6 D3 captures show (F29-F40): a
//! direct session is listed from its first timeline, by `Session.id`, and
//! leaves the list at `stopped`; a part read refused to a remote viewer
//! carries Plex's remote-pass body.
//!
//! Every direct Start is refused in production until the native clients'
//! re-decide release (owner decision 2). Each test below except the first
//! lifts that one gate for its own thread through the `cfg(test)` seam.

use std::sync::atomic::Ordering;

use super::*;
use crate::http::sharing_direct_wire::DirectByteRequest;
use crate::http::stream::file_range_head;

const PARTS: &str = "/library/parts/";

fn direct_request(playback_id: &str) -> Value {
    let mut request = start_request(playback_id);
    request["presentation"] = json!("direct");
    request["height"] = Value::Null;
    request["audio"] = Value::Null;
    request["caps"] = json!({
        "v": 2,
        "video": [{"codec": "hevc", "profiles": ["main10"], "max_height": 2160, "present": ["sdr"]}],
        "audio": ["eac3"], "containers": ["mkv"], "transports": ["hls", "progressive"]
    });
    request
}

/// A harness whose Plex answers a direct ask with direct play, and the
/// gate lifted for this test.
async fn direct_harness() -> Harness {
    super::super::direct_starts_measured_for_test();
    let h = harness_with(true).await;
    h.pms.direct_play.store(true, Ordering::SeqCst);
    h
}

/// A started direct play: the answer and the URL its bytes are read at.
async fn started(h: &Harness, player: &str) -> (Value, String) {
    let (status, answer, code) = h.start(VIEWER, &direct_request(player)).await;
    assert_eq!(status, StatusCode::OK, "{code:?} {answer}");
    let url = answer["url"].as_str().expect("url").to_owned();
    (answer, url)
}

/// One byte request, as a viewer's player sends it.
async fn bytes(
    h: &Harness,
    method: Method,
    url: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, Vec<u8>, Option<&'static str>) {
    h.call(method, url, VIEWER, headers, None).await
}

/// What Local answers for the same request on a file of the part's length.
fn local_head(method: &Method, headers: &[(&str, &str)]) -> (StatusCode, Vec<(String, String)>) {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        map.append(
            header::HeaderName::from_bytes(name.as_bytes()).expect("name"),
            value.parse().expect("value"),
        );
    }
    let demand = DirectByteRequest::from_request(method, &map).expect("demand");
    let plan = demand.plan(PART_SIZE).expect("plan");
    let (status, head) = file_range_head(plan, PART_SIZE, "video/x-matroska");
    (
        status,
        head.into_iter()
            .map(|(name, value)| (name.as_str().to_owned(), value))
            .collect(),
    )
}

fn part_reads(h: &Harness) -> Vec<String> {
    h.pms.asked(PARTS)
}

#[tokio::test]
async fn a_direct_start_is_refused_until_the_native_release() {
    let h = harness_with(true).await;
    h.pms.direct_play.store(true, Ordering::SeqCst);
    let (status, answer, code) = h.start(VIEWER, &direct_request("tv-gate")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert_eq!(code, Some("sharing_start_unsupported"));
    // Refused before Plex is asked anything about playback.
    assert!(h.pms.asked(DECISION).is_empty());
    assert!(part_reads(&h).is_empty());
    assert_eq!(h.unsettled().await, 0);
}

#[tokio::test]
async fn a_direct_start_answers_cinemas_direct_shape_and_its_bytes_are_locals() {
    let h = direct_harness().await;
    let (answer, url) = started(&h, "tv-direct").await;
    let session = session_of(&answer);
    assert_eq!(answer["presentation"], json!("direct"));
    assert_eq!(answer["length"], json!(PART_SIZE));
    assert_eq!(answer["mime"], json!("video/x-matroska"));
    assert_eq!(
        url,
        format!(
            "/api/v1/shared/imports/{}/files/{}/direct?session={session}",
            h.import, h.locator
        )
    );
    // Plex was asked for direct play of exactly this part, and no byte yet.
    let asked = h.pms.asked(DECISION);
    assert_eq!(asked.len(), 1);
    assert!(asked[0].contains("directPlay=1"), "{}", asked[0]);
    // Not a small transcode's bounds: the source's own frame, the top
    // bitrate bound.
    assert!(
        asked[0].contains("videoResolution=3840x2160"),
        "{}",
        asked[0]
    );
    assert!(asked[0].contains("maxVideoBitrate=1000000"), "{}", asked[0]);
    assert!(part_reads(&h).is_empty());
    // Its first timeline went with the Start, at 0 and before any byte
    // (F37: Plex lists it from then; F39: a timeline at 0 records nothing).
    let timelines = h.pms.asked("/:/timeline");
    assert_eq!(timelines.len(), 1, "{timelines:?}");
    assert!(
        timelines[0].contains("state=playing") && timelines[0].contains("time=0&"),
        "{}",
        timelines[0]
    );
    // A Plex token never reaches the viewer.
    assert!(!answer.to_string().contains(SERVER_TOKEN));

    let tail = format!("bytes={}-", PART_SIZE - 100);
    let cases: Vec<(Method, Vec<(&str, &str)>)> = vec![
        (Method::GET, vec![("range", "bytes=0-99")]),
        (Method::GET, vec![("range", "bytes=1000-1999")]),
        (Method::GET, vec![("range", "bytes=-50")]),
        (Method::GET, vec![("range", tail.as_str())]),
        (Method::GET, vec![("range", "bytes=999999999-")]),
        (Method::HEAD, vec![]),
        (Method::HEAD, vec![("range", "bytes=0-99")]),
        (
            Method::HEAD,
            vec![("range", "bytes=0-99"), ("if-range", "x")],
        ),
    ];
    for (method, headers) in cases {
        let before = part_reads(&h).len();
        let (status, got, body, code) = bytes(&h, method.clone(), &url, &headers).await;
        let (want, head) = local_head(&method, &headers);
        assert_eq!(status, want, "{method} {headers:?} {code:?}");
        for (name, value) in &head {
            assert_eq!(
                got.get(name.as_str()).and_then(|v| v.to_str().ok()),
                Some(value.as_str()),
                "{method} {headers:?} {name}"
            );
        }
        assert_eq!(
            got.get(header::CACHE_CONTROL).map(|v| v.as_bytes()),
            Some(&b"no-store"[..])
        );
        // Never offered as a saved copy (A-84BF9C50).
        assert!(got.get(header::CONTENT_DISPOSITION).is_none());
        // No Plex header is relayed.
        assert!(got.get("x-plex-protocol").is_none());
        let reads = part_reads(&h).len() - before;
        if status == StatusCode::PARTIAL_CONTENT && method == Method::GET {
            let range = got[header::CONTENT_RANGE].to_str().expect("range");
            let (start, end) = range
                .trim_start_matches("bytes ")
                .split_once('/')
                .and_then(|(r, _)| r.split_once('-'))
                .map(|(a, b)| {
                    (
                        a.parse::<u64>().expect("start"),
                        b.parse::<u64>().expect("end"),
                    )
                })
                .expect("content range");
            let want: Vec<u8> = (start..=end).map(part_byte).collect();
            assert_eq!(body, want, "{headers:?}");
            assert_eq!(reads, 1, "{headers:?}");
        } else {
            // HEAD and 416 are answered from the plan alone.
            assert!(body.is_empty());
            assert_eq!(reads, 0, "{method} {headers:?}");
        }
    }
    // Every part read carried the session and none carried the token in
    // its URL.
    for asked in part_reads(&h) {
        assert!(asked.starts_with(PART_KEY), "{asked}");
        assert!(asked.contains("X-Plex-Session-Identifier="), "{asked}");
        assert!(!asked.contains(SERVER_TOKEN), "{asked}");
    }
    assert!(h.pms.tokens(PARTS).iter().all(|t| t == SERVER_TOKEN));

    // A direct session has no playlist, segment, status or control.
    let base = format!("/api/v1/hls/{session}");
    for suffix in ["master.m3u8", "index.m3u8", "status"] {
        let (status, _, _, code) = h
            .call(Method::GET, &format!("{base}/{suffix}"), VIEWER, &[], None)
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{suffix}");
        assert_eq!(code, Some("sharing_resource_unsupported"), "{suffix}");
    }
    assert_eq!(h.release(&base).await, StatusCode::NO_CONTENT);
    h.settled().await;
    // Its End is the stopped timeline alone: there is no transcode to stop
    // (F32). Nothing was watched, so nothing is marked.
    assert!(h.pms.asked(STOP).is_empty());
    assert!(h
        .pms
        .asked("/:/timeline")
        .last()
        .is_some_and(|t| t.contains("state=stopped")));
    assert!(h.pms.asked("/:/scrobble").is_empty());
}

#[tokio::test]
async fn a_long_range_is_read_from_plex_as_bounded_sequential_sub_ranges() {
    let h = direct_harness().await;
    let (_, url) = started(&h, "tv-long").await;
    let max = plurx_plex::playback::MAX_PART_RANGE_BYTES;
    let end = 2 * max + 999;
    let range = format!("bytes=0-{end}");
    let (status, _, body, code) = bytes(&h, Method::GET, &url, &[("range", &range)]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT, "{code:?}");
    assert_eq!(body.len() as u64, end + 1);
    assert!(body
        .iter()
        .enumerate()
        .all(|(i, b)| *b == part_byte(i as u64)));
    // Three closed ranges, in order, none longer than the bound.
    let ranges: Vec<String> = h
        .pms
        .seen
        .lock()
        .expect("seen")
        .iter()
        .filter(|(uri, _)| uri.starts_with(PARTS))
        .map(|(uri, _)| uri.clone())
        .collect();
    assert_eq!(ranges.len(), 3, "{ranges:?}");
}

#[tokio::test]
async fn plex_answering_a_direct_ask_with_a_transcode_is_direct_unavailable() {
    let h = direct_harness().await;
    h.pms.direct_play.store(false, Ordering::SeqCst);
    let (status, answer, code) = h.start(VIEWER, &direct_request("tv-1001")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert_eq!(code, Some("sharing_plex_direct_unavailable"));
    assert_eq!(
        answer["message"],
        json!(crate::http::shared_receiver_ingress::viewer_sentence(
            "sharing_plex_direct_unavailable"
        ))
    );
    // Abandoned: no transcode started, no byte read, the row settles.
    assert!(h.pms.asked(START).is_empty());
    assert!(part_reads(&h).is_empty());
    h.settled().await;
}

#[tokio::test]
async fn plex_declining_direct_play_for_a_bound_or_bandwidth_is_direct_unavailable() {
    // F35's captures: 3000 for a width the file exceeds, 3001 for
    // bandwidth. Both are the client's to decide again; Plex is never asked
    // to stop anything (a direct ask starts nothing).
    for (n, fixture) in [
        "pms-playback/decision-direct-width-Bs.json",
        "pms-playback/decision-direct-bandwidth-Bs.json",
    ]
    .into_iter()
    .enumerate()
    {
        let h = direct_harness().await;
        *h.pms.direct_decision.lock().expect("direct decision") = Some(fixture);
        let (status, answer, code) = h.start(VIEWER, &direct_request(&format!("tv-3{n}"))).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{fixture} {answer}"
        );
        assert_eq!(code, Some("sharing_plex_direct_unavailable"), "{fixture}");
        assert_eq!(h.pms.asked(DECISION).len(), 1);
        assert!(h.pms.asked(START).is_empty());
        assert!(h.pms.asked(STOP).is_empty(), "{fixture}");
        assert!(part_reads(&h).is_empty());
        h.settled().await;
    }
}

#[tokio::test]
async fn a_capped_quality_a_subtitle_or_uncovered_caps_never_ask_plex_direct() {
    let h = direct_harness().await;
    let mut capped = direct_request("tv-capped");
    capped["height"] = json!(1080);
    let mut subtitled = direct_request("tv-subtitled");
    subtitled["subtitle"] = json!(2);
    let mut uncovered = direct_request("tv-uncovered");
    uncovered["caps"]["video"][0]["max_height"] = json!(1080);
    let mut slow = direct_request("tv-slow");
    slow["caps"]["video"][0]["max_bitrate_bps"] = json!(1_000_000);
    for request in [capped, subtitled, uncovered, slow] {
        let (status, answer, code) = h.start(VIEWER, &request).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(code, Some("sharing_plex_direct_unavailable"), "{request}");
    }
    // Refused before Plex was asked anything about playback.
    assert!(h.pms.asked(DECISION).is_empty());
    assert_eq!(h.unsettled().await, 0);
}

#[tokio::test]
async fn plex_refusing_the_bytes_ends_the_session_and_is_never_a_401_or_403() {
    // Plex's remote-pass 403: remote streaming not allowed for this viewer
    // (F7, F31).
    let h = direct_harness().await;
    let (_, url) = started(&h, "tv-403").await;
    h.pms.pass_refused.store(true, Ordering::SeqCst);
    let (status, _, _, code) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-99")]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(code, Some("sharing_plex_remote_not_allowed"));
    // The session ended with its reason, and says so afterwards.
    let (status, _, _, code) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-99")]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(code, Some("sharing_plex_remote_not_allowed"));
    h.settled().await;
    let (status, _, _, code) = bytes(&h, Method::HEAD, &url, &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(code, Some("sharing_plex_remote_not_allowed"));

    // 401, a redirect-free not-found and a changed size each end it as 503.
    for (case, setup) in [("401", 0_u8), ("404", 1), ("size", 2)] {
        let h = direct_harness().await;
        let (_, url) = started(&h, &format!("tv-{case}")).await;
        match setup {
            0 => h.pms.refused_at.lock().expect("refused at").push((
                "/library/parts",
                SERVER_TOKEN.into(),
                StatusCode::UNAUTHORIZED,
            )),
            1 => h.pms.refused_at.lock().expect("refused at").push((
                "/library/parts",
                SERVER_TOKEN.into(),
                StatusCode::NOT_FOUND,
            )),
            _ => *h.pms.part_total.lock().expect("total") = Some(PART_SIZE + 1),
        }
        let (status, _, _, code) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-99")]).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{case} {code:?}");
        assert_eq!(code, Some("sharing_delivery_unavailable"), "{case}");
        h.settled().await;
        let (status, _, _, _) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-99")]).await;
        assert!(
            !matches!(status.as_u16(), 401 | 403),
            "{case}: an ended session answered {status}"
        );
    }

    // Any other 403, and a 503 (a session Plex decided to transcode, F36):
    // direct play is unavailable, final and never retried; the client
    // decides again for a transcode.
    for (case, refusal) in [
        ("bare-403", StatusCode::FORBIDDEN),
        ("503", StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let h = direct_harness().await;
        let (_, url) = started(&h, &format!("tv-{case}")).await;
        h.pms.refused_at.lock().expect("refused at").push((
            "/library/parts",
            SERVER_TOKEN.into(),
            refusal,
        ));
        let (status, _, _, code) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-99")]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{case}");
        assert_eq!(code, Some("sharing_plex_direct_unavailable"), "{case}");
        // Final: the session ended, Plex is asked nothing more, and its
        // later requests answer the same reason.
        h.pms.refused_at.lock().expect("refused at").clear();
        h.settled().await;
        let reads = part_reads(&h).len();
        for method in [Method::GET, Method::HEAD] {
            let (status, _, _, code) = bytes(&h, method, &url, &[("range", "bytes=0-99")]).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{case}");
            assert_eq!(code, Some("sharing_plex_direct_unavailable"), "{case}");
        }
        assert_eq!(part_reads(&h).len(), reads, "{case}: never retried");
        assert!(h.pms.asked(STOP).is_empty(), "{case}");
    }

    // 429 from Plex: retry later, the session goes on.
    let h = direct_harness().await;
    let (_, url) = started(&h, "tv-429").await;
    h.pms.refused_at.lock().expect("refused at").push((
        "/library/parts",
        SERVER_TOKEN.into(),
        StatusCode::TOO_MANY_REQUESTS,
    ));
    let (status, headers, _, _) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-99")]).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(headers.contains_key(header::RETRY_AFTER));
    h.pms.refused_at.lock().expect("refused at").clear();
    let (status, _, _, _) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-99")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
}

#[tokio::test]
async fn only_the_sessions_own_file_and_viewer_read_its_bytes() {
    let h = direct_harness().await;
    let (answer, url) = started(&h, "tv-bind").await;
    let session = session_of(&answer);
    // Another login is refused.
    let other = h
        .state()
        .store
        .create_user("plex-direct-other", "fixture-hash", false)
        .await
        .expect("other");
    h.state()
        .store
        .create_token(&plurx_core::auth::hash_token("other-login"), other.id, None)
        .await
        .expect("login");
    let (status, _, _, _) = h
        .call_as(
            "other-login",
            Method::GET,
            &url,
            VIEWER,
            &[("range", "bytes=0-9")],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(part_reads(&h).is_empty(), "no byte was asked of Plex");
    // A session id that is not this session's is no capability.
    let forged = url.replace(&session.to_string(), &Uuid::new_v4().to_string());
    let (status, _, _, _) = bytes(&h, Method::GET, &forged, &[("range", "bytes=0-9")]).await;
    assert!(
        matches!(status.as_u16(), 404 | 503),
        "a foreign session answered {status}"
    );
    assert!(part_reads(&h).is_empty(), "no byte was asked of Plex");
}

#[tokio::test]
async fn open_bodies_are_bounded_per_session() {
    let h = direct_harness().await;
    let (answer, url) = started(&h, "tv-cap").await;
    let session = h
        .state()
        .sharing
        .plex_sessions
        .get(session_of(&answer))
        .expect("session");
    let held: Vec<_> = (0..crate::plex_source::direct::MAX_OPEN_BODIES)
        .map(|_| session.try_open_body(crate::plex_source::direct::MAX_OPEN_BODIES))
        .collect();
    assert!(held.iter().all(Option::is_some));
    let (status, _, _, code) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-9")]).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code, Some("sharing_delivery_capacity"));
    drop(held);
    let (status, _, _, _) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-9")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
}

#[tokio::test]
async fn the_owner_serves_a_forwarded_direct_request_and_the_edge_relays_it() {
    use crate::http::shared_receiver_playback::forwarding::{
        PlexDirectReference, PlexForwardOperation,
    };
    let h = direct_harness().await;
    let (answer, url) = started(&h, "tv-hop").await;
    let session = session_of(&answer);
    let route = super::forwarding::route(&h, session).await;
    let stored = h
        .state()
        .store
        .sharing_import(h.import)
        .await
        .expect("import")
        .expect("present");
    let key = h.receiver.locator_key().await;
    let reference = key
        .verify(&h.locator, h.import, stored.summary.lifecycle_generation)
        .expect("reference");
    let mut demand_headers = HeaderMap::new();
    demand_headers.insert(header::RANGE, "bytes=10-19".parse().expect("range"));
    let demand = DirectByteRequest::from_request(&Method::GET, &demand_headers).expect("demand");
    let (status, body) = super::forwarding::owner(
        &h,
        super::forwarding::hop(
            &route,
            PlexForwardOperation::Direct {
                demand: demand.clone(),
                reference: PlexDirectReference::from_reference(&reference),
            },
        ),
    )
    .await
    .expect("served");
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, (10..=19).map(part_byte).collect::<Vec<_>>());
    // The viewer address Plex saw is the one the edge carried.
    assert!(h
        .pms
        .forwarded(PARTS)
        .iter()
        .all(|(_, viewer)| viewer.as_deref() == Some(VIEWER)));

    // The edge: a live route owned by a node it cannot reach is 503, never
    // the owner's refusal passed through.
    super::forwarding::owned_elsewhere(&h, session, &route).await;
    let (status, _, _, code) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-9")]).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{code:?}");
}

/// A byte request whose body is left to the test to read: an open body.
async fn open_bytes(h: &Harness, url: &str, range: &str) -> Response {
    let mut request = Request::builder()
        .method(Method::GET)
        .uri(url)
        .header(header::AUTHORIZATION, format!("Bearer {}", h.login))
        .header(header::RANGE, range)
        .body(Body::empty())
        .expect("request");
    request.extensions_mut().insert(ConnectInfo(SocketAddr::new(
        VIEWER.parse().expect("peer"),
        40_000,
    )));
    crate::http::router(h.state().clone())
        .oneshot(request)
        .await
        .expect("response")
}

/// Read a body until it ends: the bytes read, and whether it was cut.
async fn drain(
    body: &mut (impl futures_util::Stream<Item = Result<bytes::Bytes, axum::Error>> + Unpin),
    read: &mut usize,
) -> bool {
    use futures_util::StreamExt;
    while let Some(frame) = body.next().await {
        match frame {
            Ok(frame) => *read += frame.len(),
            Err(_) => return true,
        }
    }
    false
}

/// A GET of two sub-ranges: the first frame is read, then `between` runs
/// while the second sub-range has not been asked for. Answers the bytes
/// read, whether the body was cut, and how many part reads Plex saw.
async fn interrupted<F, Fut>(h: &Harness, url: &str, between: F) -> (usize, bool, usize)
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    use futures_util::StreamExt;
    let max = plurx_plex::playback::MAX_PART_RANGE_BYTES;
    let response = open_bytes(h, url, &format!("bytes=0-{}", max + 99)).await;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    let mut body = response.into_body().into_data_stream();
    let mut read = body.next().await.expect("a frame").expect("bytes").len();
    assert_eq!(part_reads(h).len(), 1, "one sub-range in flight");
    between().await;
    let cut = drain(&mut body, &mut read).await;
    (read, cut, part_reads(h).len())
}

#[tokio::test]
async fn a_plex_403_cuts_a_body_in_flight_and_its_reason_answers_after() {
    let h = direct_harness().await;
    let (_, url) = started(&h, "tv-cut").await;
    let max = plurx_plex::playback::MAX_PART_RANGE_BYTES;
    let (read, cut, reads) = interrupted(&h, &url, || async {
        h.pms.pass_refused.store(true, Ordering::SeqCst);
    })
    .await;
    assert!(cut, "the body was cut, not ended");
    assert_eq!(
        read as u64, max,
        "only the first sub-range reached the viewer"
    );
    assert_eq!(reads, 2, "the second sub-range was asked and refused");
    h.settled().await;
    for method in [Method::GET, Method::HEAD] {
        let (status, _, _, code) = bytes(&h, method, &url, &[("range", "bytes=0-9")]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(code, Some("sharing_plex_remote_not_allowed"));
    }
    assert_eq!(
        part_reads(&h).len(),
        2,
        "an ended session asks Plex nothing"
    );
}

#[tokio::test]
async fn a_revocation_mid_body_stops_it_at_the_next_chunk() {
    let h = direct_harness().await;
    let (answer, url) = started(&h, "tv-revoke").await;
    let session = h
        .state()
        .sharing
        .plex_sessions
        .get(session_of(&answer))
        .expect("registered");
    let max = plurx_plex::playback::MAX_PART_RANGE_BYTES;
    let (read, cut, reads) = interrupted(&h, &url, || async {
        h.state()
            .store
            .put_setting(PLEX_SOURCE_ENABLED, "false")
            .await
            .expect("switch off");
        assert!(session.renew(h.state()).await.is_err());
    })
    .await;
    assert!(cut, "the body was cut, not ended");
    // Cut at the next chunk, inside the first sub-range (S5).
    assert!((read as u64) < max, "{read} bytes reached the viewer");
    assert_eq!(reads, 1, "the next sub-range was never asked of Plex");
    let (status, _, _, _) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-9")]).await;
    assert!(!matches!(status.as_u16(), 206 | 401 | 403), "{status}");
    assert_eq!(part_reads(&h).len(), 1);
}

#[tokio::test]
async fn an_idle_direct_session_ends_and_an_open_body_keeps_it() {
    let h = direct_harness().await;
    let (answer, url) = started(&h, "tv-idle").await;
    let session = h
        .state()
        .sharing
        .plex_sessions
        .get(session_of(&answer))
        .expect("registered");
    let second = std::time::Duration::from_secs(1);
    // An open body keeps it, however long it stays open.
    let open = open_bytes(&h, &url, "bytes=0-9").await;
    assert_eq!(open.status(), StatusCode::PARTIAL_CONTENT);
    let touched = session.last_activity();
    assert!(!session.idle_at(touched + IDLE_TIMEOUT * 10));
    drop(open);
    assert!(session.idle_at(touched + IDLE_TIMEOUT + second));
    // A byte request touches it.
    let (status, _, _, _) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-9")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    let touched = session.last_activity();
    assert!(session
        .tick(h.state(), touched + IDLE_TIMEOUT - second)
        .await
        .is_ok());
    assert_eq!(
        session
            .tick(h.state(), touched + IDLE_TIMEOUT + second)
            .await,
        Err("expired")
    );
    h.settled().await;
    // Ended with no recorded reason: 404, and Plex is asked nothing.
    let reads = part_reads(&h).len();
    let (status, _, _, code) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-9")]).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{code:?}");
    assert_eq!(code, Some("sharing_delivery_unavailable"));
    assert_eq!(part_reads(&h).len(), reads);
    assert!(h.pms.asked("/:/scrobble").is_empty());
    // Ended by its stopped timeline (at 0: no position was reported), never
    // a transcode stop (F32).
    assert!(h.pms.asked(STOP).is_empty());
    let stopped = h
        .pms
        .asked("/:/timeline")
        .into_iter()
        .rfind(|t| t.contains("state=stopped"))
        .expect("a stopped timeline");
    assert!(stopped.contains("time=0&"), "{stopped}");
}

#[tokio::test]
async fn a_locator_for_another_file_is_forbidden() {
    let h = direct_harness().await;
    let (answer, url) = started(&h, "tv-other").await;
    let session = session_of(&answer);
    let state = h.state();
    let other = SourceId::parse("2").expect("id");
    let Ok((_, CatalogueReply::Item(details))) = state
        .sharing
        .read_catalogue(
            state,
            h.import,
            h.viewer,
            CatalogueRead::Item(other.clone()),
        )
        .await
    else {
        panic!("movie 2");
    };
    let file = details.files.first().expect("movie 2's file");
    let stored = state
        .store
        .sharing_import(h.import)
        .await
        .expect("import")
        .expect("present");
    let locator = h
        .receiver
        .locator_key()
        .await
        .issue(&FileLocatorReference {
            item: SharedReference {
                import_id: h.import,
                server_id: stored.summary.source_server_id,
                catalogue_epoch: stored.summary.catalogue_epoch,
                library_id: SourceId::parse("1").expect("id"),
                item_id: other,
            },
            lifecycle_generation: stored.summary.lifecycle_generation,
            file_id: file.file_id.clone(),
            revision: file.revision.clone(),
        })
        .expect("locator")
        .as_str()
        .to_owned();
    let foreign = format!(
        "/api/v1/shared/imports/{}/files/{locator}/direct?session={session}",
        h.import
    );
    assert_ne!(foreign, url);
    let (status, _, _, code) = bytes(&h, Method::GET, &foreign, &[("range", "bytes=0-9")]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(code, Some("sharing_delivery_forbidden"));
    assert!(part_reads(&h).is_empty());
    // The session's own locator still serves.
    let (status, _, _, _) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-9")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
}

#[tokio::test]
async fn a_direct_timeline_follows_byte_activity_and_reports_the_real_position() {
    let h = direct_harness().await;
    let (answer, url) = started(&h, "tv-timeline").await;
    let held = h
        .state()
        .sharing
        .plex_sessions
        .get(session_of(&answer))
        .expect("registered");
    // Bytes alone make up no position: past the Start's own timeline at 0,
    // Plex is told nothing until the viewer's own position arrives.
    let (status, _, _, _) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-9")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    let now = std::time::Instant::now();
    assert_eq!(held.plex_position(now), None);
    let from = h.pms.asked("/:/timeline").len();
    held.report_at(now).await.expect("timeline");
    assert_eq!(h.pms.asked("/:/timeline").len(), from, "no made-up report");

    // A beat's position: playing while bytes moved in the last 30 s,
    // paused after, at the same position.
    held.report_position(41_000, None, now);
    assert_eq!(
        held.plex_position(now),
        Some((TimelineState::Playing, 41_000))
    );
    let stale = now + REPORT_STALE + std::time::Duration::from_secs(1);
    assert_eq!(
        held.plex_position(stale),
        Some((TimelineState::Paused, 41_000))
    );
    held.report_at(now).await.expect("timeline");
    held.report_at(stale).await.expect("timeline");
    let sent = h.pms.asked("/:/timeline")[from..].to_vec();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(
        sent[0].contains("state=playing") && sent[0].contains("time=41000&"),
        "{}",
        sent[0]
    );
    assert!(
        sent[1].contains("state=paused") && sent[1].contains("time=41000&"),
        "{}",
        sent[1]
    );

    // The real position, also past Plex's threshold: no 89 % clamp (F38
    // shows Plex records a direct play's position as a transcode's), held
    // only to the duration.
    let duration = held.served().expect("served").duration_ms;
    held.report_position(duration + 5_000, None, now);
    assert_eq!(
        held.plex_position(now),
        Some((TimelineState::Playing, duration))
    );
}

/// A direct play's End marks through `scrobble::reconcile` like any
/// playback (T6 slice C, item 9): a watched last beat scrobbles once, and a
/// view Plex counted itself past its threshold is never counted again.
#[tokio::test]
async fn a_direct_play_marks_through_the_same_end_as_a_transcode() {
    async fn watched_beat(h: &Harness, session: Uuid, position_ms: i64) {
        let body = json!({"session_id": session, "sequence": 1,
                          "position_ms": position_ms, "duration_ms": 90_015, "watched": true});
        let (status, _, bytes, code) = h
            .call(
                Method::POST,
                &format!("/api/v1/shared/imports/{}/items/1/progress", h.import),
                VIEWER,
                &[(header::CONTENT_TYPE.as_str(), "application/json")],
                Some(&body),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{code:?} {}",
            String::from_utf8_lossy(&bytes)
        );
    }
    // Watched by the viewer's own measure, below Plex's: End scrobbles
    // (count 0 -> 1). A direct play's timeline carries the part's own
    // duration (90 015 ms), so the position must stay under Plex's 90 % of
    // it, or the stopped timeline counts the view and End rightly sends
    // nothing.
    let h = direct_harness().await;
    let (answer, _) = started(&h, "tv-mark").await;
    let session = session_of(&answer);
    watched_beat(&h, session, 75_000).await;
    let base = format!("/api/v1/hls/{session}");
    assert_eq!(h.release(&base).await, StatusCode::NO_CONTENT);
    h.settled().await;
    assert!(h.pms.asked(STOP).is_empty());
    assert_eq!(h.pms.asked("/:/scrobble").len(), 1);
    assert_eq!(h.pms.view_count(SERVER_TOKEN), 1);

    // Past it: Plex counted the view from the timeline (F38), so End sends
    // nothing and the count stays 1.
    let h = direct_harness().await;
    let (answer, _) = started(&h, "tv-counted").await;
    let session = session_of(&answer);
    let held = h
        .state()
        .sharing
        .plex_sessions
        .get(session)
        .expect("registered");
    watched_beat(&h, session, 350_000).await;
    held.report_at(std::time::Instant::now())
        .await
        .expect("timeline");
    assert_eq!(h.pms.view_count(SERVER_TOKEN), 1);
    let base = format!("/api/v1/hls/{session}");
    assert_eq!(h.release(&base).await, StatusCode::NO_CONTENT);
    h.settled().await;
    assert!(h.pms.asked("/:/scrobble").is_empty());
    assert_eq!(h.pms.view_count(SERVER_TOKEN), 1);
}

/// The owned-server check (D2) on a direct play: Plex lists it by
/// `Session.id` from the Start's timeline (F29, F37); `wan` lets it play,
/// `lan` ends it, and a session Plex never lists ends after three checks
/// (fail closed, amendment 8), counted from the first timeline.
#[tokio::test]
async fn the_owned_server_check_finds_a_direct_play_by_its_session_id() {
    // Listed `wan` (F29): it plays on.
    let h = direct_harness().await;
    let (answer, url) = started(&h, "tv-d2-wan").await;
    let held = h
        .state()
        .sharing
        .plex_sessions
        .get(session_of(&answer))
        .expect("registered");
    assert_eq!(held.classified_local().await, Some(false));
    let mut attempts = 0;
    assert!(!held.d2_check(h.state(), &mut attempts).await);
    assert!(held.serving(clock_ms()));
    let (status, _, _, _) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-9")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);

    // Never listed: three checks, then it ends.
    let h = direct_harness().await;
    h.pms.unlisted.store(true, Ordering::SeqCst);
    let (answer, _) = started(&h, "tv-d2-unlisted").await;
    let held = h
        .state()
        .sharing
        .plex_sessions
        .get(session_of(&answer))
        .expect("registered");
    let mut attempts = 0;
    assert!(!held.d2_check(h.state(), &mut attempts).await);
    assert!(!held.d2_check(h.state(), &mut attempts).await);
    assert!(held.d2_check(h.state(), &mut attempts).await);
    h.settled().await;
    assert!(h.pms.asked(STOP).is_empty());

    // Classified `lan`: the actor's first check, right after the Start,
    // ends it before any byte was read.
    let h = direct_harness().await;
    h.pms.listed_lan.store(true, Ordering::SeqCst);
    let (_, url) = started(&h, "tv-d2-lan").await;
    h.settled().await;
    let (status, _, _, _) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-9")]).await;
    assert_ne!(status, StatusCode::PARTIAL_CONTENT);
    assert!(part_reads(&h).is_empty());
    assert!(h.pms.asked(STOP).is_empty());
}

#[tokio::test]
async fn the_direct_budget_is_four_and_leaves_transcodes_theirs() {
    let h = direct_harness().await;
    for n in 0..4 {
        started(&h, &format!("tv-budget-{n}")).await;
    }
    let (status, answer, code) = h.start(VIEWER, &direct_request("tv-budget-4")).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
    assert_eq!(code, Some("sharing_start_capacity"));
    // A transcode still has its own budget.
    let (status, answer, code) = h.start(VIEWER, &start_request("tv-budget-hls")).await;
    assert_eq!(status, StatusCode::OK, "{code:?} {answer}");
    assert!(answer["playlist_url"].is_string(), "{answer}");
}

#[tokio::test]
async fn concurrent_open_bodies_are_bounded_per_session() {
    let h = direct_harness().await;
    let (_, url) = started(&h, "tv-concurrent").await;
    // Four bodies held open by a slow reader: each holds its slot until
    // it is dropped or read to the end.
    let held = futures_util::future::join_all(
        (0..crate::plex_source::direct::MAX_OPEN_BODIES).map(|_| open_bytes(&h, &url, "bytes=0-9")),
    )
    .await;
    assert!(held
        .iter()
        .all(|r| r.status() == StatusCode::PARTIAL_CONTENT));
    let (status, _, _, code) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-9")]).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code, Some("sharing_delivery_capacity"));
    // HEAD opens no body and is never counted.
    let (status, _, _, _) = bytes(&h, Method::HEAD, &url, &[]).await;
    assert_eq!(status, StatusCode::OK);
    // A body read to its end gives its slot back.
    let mut held = held.into_iter();
    let first = held.next().expect("a body");
    let body = axum::body::to_bytes(first.into_body(), usize::MAX)
        .await
        .expect("body");
    assert_eq!(body.to_vec(), (0..10).map(part_byte).collect::<Vec<_>>());
    let (status, _, _, _) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-9")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
}

/// Review fix 1: a Start whose first timeline Plex did not take never
/// leaves bytes flowing unchecked. Each D2 check sends the timeline at 0
/// again; after three without one taken, the direct play ends (fail
/// closed), with no beat ever reported.
#[tokio::test]
async fn a_direct_play_whose_timeline_plex_never_takes_ends_after_three_checks() {
    let h = direct_harness().await;
    h.pms.refused_at.lock().expect("refused at").push((
        "/:/timeline",
        SERVER_TOKEN.into(),
        StatusCode::INTERNAL_SERVER_ERROR,
    ));
    let (answer, _) = started(&h, "tv-d2-untold").await;
    let held = h
        .state()
        .sharing
        .plex_sessions
        .get(session_of(&answer))
        .expect("registered");
    let asked = h.pms.asked("/:/timeline").len();
    let mut attempts = 0;
    assert!(!held.d2_check(h.state(), &mut attempts).await);
    assert!(!held.d2_check(h.state(), &mut attempts).await);
    assert!(held.d2_check(h.state(), &mut attempts).await);
    // Each check sent the timeline at 0 again.
    let sent = h.pms.asked("/:/timeline")[asked..].to_vec();
    assert!(sent.len() >= 3, "{sent:?}");
    assert!(sent
        .iter()
        .all(|t| t.contains("state=playing") && t.contains("time=0&")));
    // Its End's stopped timeline goes through once Plex answers again.
    h.pms.refused_at.lock().expect("refused at").clear();
    h.settled().await;
    assert!(h.pms.asked(STOP).is_empty());
}

/// Review nit: Plex refusing the account on the Start's own timeline is
/// the Start's answer (the token refusal), never a 200 for a session that
/// is already ending.
#[tokio::test]
async fn a_start_timeline_plex_refuses_the_account_for_is_the_starts_answer() {
    let h = direct_harness().await;
    h.pms.refused_at.lock().expect("refused at").push((
        "/:/timeline",
        SERVER_TOKEN.into(),
        StatusCode::UNAUTHORIZED,
    ));
    let (status, answer, code) = h.start(VIEWER, &direct_request("tv-timeline-401")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(code, Some("sharing_plex_token_rejected"));
    assert!(part_reads(&h).is_empty());
    h.settled().await;
}

/// Review fix 2: a byte-path `direct_unavailable` (a part 503, F36) is
/// remembered by player and part, so the client's Start recovery (a fresh
/// direct Start) answers `direct_unavailable` without asking Plex, and the
/// client decides again for a transcode. Another player is not affected.
#[tokio::test]
async fn a_refused_read_makes_the_players_next_direct_start_direct_unavailable() {
    let h = direct_harness().await;
    let (_, url) = started(&h, "tv-recover").await;
    h.pms.refused_at.lock().expect("refused at").push((
        "/library/parts",
        SERVER_TOKEN.into(),
        StatusCode::SERVICE_UNAVAILABLE,
    ));
    let (status, _, _, code) = bytes(&h, Method::GET, &url, &[("range", "bytes=0-99")]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(code, Some("sharing_plex_direct_unavailable"));
    h.pms.refused_at.lock().expect("refused at").clear();
    h.settled().await;
    let decisions = h.pms.asked(DECISION).len();
    let (status, answer, code) = h.start(VIEWER, &direct_request("tv-recover")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert_eq!(code, Some("sharing_plex_direct_unavailable"));
    assert_eq!(h.pms.asked(DECISION).len(), decisions, "Plex is not asked");
    // The same player's transcode Start is untouched by the memo.
    let (status, answer, code) = h.start(VIEWER, &start_request("tv-recover")).await;
    assert_eq!(status, StatusCode::OK, "{code:?} {answer}");
    // Another player still plays the part directly.
    let (status, answer, code) = h.start(VIEWER, &direct_request("tv-other")).await;
    assert_eq!(status, StatusCode::OK, "{code:?} {answer}");
}

/// Review test (item 8): a cluster with a member that lacks
/// `plex_direct_v1` (an older binary) answers a direct Start
/// `direct_unavailable` before Plex is asked anything.
#[tokio::test]
async fn a_member_without_plex_direct_makes_a_direct_start_direct_unavailable() {
    let h = direct_harness().await;
    super::super::direct_members_unready_for_test();
    let (status, answer, code) = h.start(VIEWER, &direct_request("tv-older")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert_eq!(code, Some("sharing_plex_direct_unavailable"));
    assert!(h.pms.asked(DECISION).is_empty());
    assert_eq!(h.unsettled().await, 0);
}

/// Review test (item 4): the sweep ends a direct row whose owner lapsed by
/// its `stopped` timeline at 0 under the row's own token (harmless, F39;
/// Plex delists it at once, F37), never a transcode stop, and settles it
/// `absent`.
#[tokio::test]
async fn the_sweep_tells_plex_a_lapsed_direct_play_stopped_and_settles_it() {
    let h = direct_harness().await;
    let (answer, _) = started(&h, "tv-direct-orphan").await;
    let session_id = session_of(&answer);
    let session = h
        .state()
        .sharing
        .plex_sessions
        .get(session_id)
        .expect("registered");
    let incarnation = session.incarnation.to_string();
    // The owner is gone and its lease lapsed.
    h.state().sharing.plex_sessions.remove(session_id);
    rusqlite::Connection::open(h.receiver.path())
        .expect("writer")
        .execute(
            "UPDATE media_sessions SET lease_expires_at_ms=?1 WHERE incarnation_id=?2",
            rusqlite::params![clock_ms() - 1, incarnation],
        )
        .expect("lapse");
    let from = h.pms.asked("/:/timeline").len();
    let mut attempts = super::super::super::sweep::Attempts::new();
    super::super::super::sweep::sweep_once(h.state(), &mut attempts).await;
    assert_eq!(h.unsettled().await, 0);
    assert!(h.pms.asked(STOP).is_empty());
    let told: Vec<_> = h.pms.asked("/:/timeline")[from..]
        .iter()
        .filter(|t| t.contains(&incarnation))
        .cloned()
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        told[0].contains("state=stopped") && told[0].contains("time=0&"),
        "{}",
        told[0]
    );
    assert!(h
        .pms
        .tokens("/:/timeline")
        .iter()
        .all(|token| token == SERVER_TOKEN));
    let settled: String = rusqlite::Connection::open(h.receiver.path())
        .expect("reader")
        .query_row(
            "SELECT end_settled FROM sharing_plex_sessions WHERE incarnation_id=?1",
            [&incarnation],
            |row| row.get(0),
        )
        .expect("settled");
    assert_eq!(settled, "absent");
}
