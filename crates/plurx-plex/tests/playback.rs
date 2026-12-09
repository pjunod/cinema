//! Plex playback calls against a loopback fake serving scrubbed T0 captures
//! (`tests/fixtures/pms-playback`).

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use plurx_plex::net::ConnectionClass;
use plurx_plex::playback::{
    DecisionOutcome, Delivery, DirectPlayProfile, PlaybackParams, SessionWire, StopOutcome,
    SubtitleChoice, TimelineState,
};
use plurx_plex::{ClientInfo, PlexToken, PmsClient, PmsError, ServerTarget};

const FIXTURE_SESSION: &str = "00000000-0000-4000-8000-000000000002";
/// The scrubbed session the owner's status fixture lists.
const STATUS_SESSION: &str = "00000000-0000-4000-8000-000000000009";
const SESSION: &str = "5b0e6a0e-1c2d-4e5f-8a9b-0c1d2e3f4a5b";
/// The scrubbed direct session the T6 D3 listing fixture names.
const DIRECT_STATUS_SESSION: &str = "00000000-0000-4000-8000-0000000000d1";
const PUBLIC: &str = "203.0.113.9";

fn fixture(name: &str) -> String {
    let path = format!(
        "{}/tests/fixtures/pms-playback/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[derive(Clone, Default)]
struct Fake {
    seen: Arc<Mutex<Vec<(String, HeaderMap)>>>,
    stopped: Arc<Mutex<bool>>,
}

impl Fake {
    fn record(&self, uri: &Uri, h: &HeaderMap) {
        self.seen
            .lock()
            .expect("lock")
            .push((uri.to_string(), h.clone()));
    }
}

fn json(body: String) -> Response {
    ([("content-type", "application/json")], body).into_response()
}

fn remote(h: &HeaderMap) -> bool {
    h.get("x-forwarded-for").is_some_and(|v| v == PUBLIC)
}

async fn decision(
    State(f): State<Fake>,
    Query(q): Query<HashMap<String, String>>,
    uri: Uri,
    h: HeaderMap,
) -> Response {
    f.record(&uri, &h);
    if remote(&h) {
        return json(fixture("decision-remote-refused.json"));
    }
    let path = q.get("path").map(String::as_str);
    let subtitles = q.get("subtitles").map(String::as_str);
    let direct = q.get("directPlay").map(String::as_str) == Some("1");
    json(fixture(
        // D3 (F35): a direct ask Plex will not play directly, for a bound
        // (the width, 3000) or for bandwidth (3001).
        if direct && path == Some("/library/metadata/5") {
            "decision-direct-width-Bs.json"
        } else if direct && path == Some("/library/metadata/6") {
            "decision-direct-bandwidth-Bs.json"
        } else if direct && path == Some("/library/metadata/7") {
            // The top bitrate bound at the file's own frame: direct play.
            "decision-direct-max-Bs.json"
        } else if direct {
            "decision-direct-play.json"
        } else if path == Some("/library/metadata/4") {
            // Plex's own default: the account's subtitle as a separate stream.
            "decision-transcode.json"
        } else if subtitles == Some("burn") {
            "decision-burn.json"
        } else {
            "decision-no-subtitles.json"
        },
    ))
}

async fn start(
    State(f): State<Fake>,
    Query(q): Query<HashMap<String, String>>,
    uri: Uri,
    h: HeaderMap,
) -> Response {
    f.record(&uri, &h);
    // Item 3 answers with a master naming someone else's session.
    if q.get("path").map(String::as_str) == Some("/library/metadata/3") {
        return fixture("master.m3u8").into_response();
    }
    let session = q.get("session").cloned().unwrap_or_default();
    fixture("master.m3u8")
        .replace(FIXTURE_SESSION, &session)
        .into_response()
}

async fn index(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    f.record(&uri, &h);
    fixture("index.m3u8").into_response()
}

async fn segment(
    State(f): State<Fake>,
    Path(_): Path<(String, String)>,
    uri: Uri,
    h: HeaderMap,
) -> Response {
    f.record(&uri, &h);
    ([("content-type", "video/mp2t")], vec![0x47u8; 188 * 4]).into_response()
}

async fn stop(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    f.record(&uri, &h);
    let mut stopped = f.stopped.lock().expect("lock");
    if *stopped {
        return StatusCode::NOT_FOUND.into_response();
    }
    *stopped = true;
    StatusCode::OK.into_response()
}

async fn timeline(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    f.record(&uri, &h);
    json(fixture("timeline-playing.json"))
}

async fn status(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    f.record(&uri, &h);
    json(fixture("status-sessions-owner.json").replace(STATUS_SESSION, SESSION))
}

async fn sessions(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    f.record(&uri, &h);
    json(fixture("transcode-sessions.json"))
}

async fn part(
    State(f): State<Fake>,
    Path((id, _, _)): Path<(String, String, String)>,
    uri: Uri,
    h: HeaderMap,
) -> Response {
    f.record(&uri, &h);
    // A remote viewer without a pass: Plex's own refusal body (F31).
    if remote(&h) {
        return (
            StatusCode::FORBIDDEN,
            [("content-type", "text/plain")],
            fixture("part-remote-pass-refused-Bs.txt"),
        )
            .into_response();
    }
    // 7 refuses with a bare 403; 8 answers as a session Plex decided to
    // transcode does (F36).
    match id.as_str() {
        "7" => return StatusCode::FORBIDDEN.into_response(),
        "8" => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                [("content-type", "text/html")],
                fixture("part-transcode-session-Bs.html"),
            )
                .into_response()
        }
        _ => {}
    }
    let body: Vec<u8> = (0u8..=255).cycle().take(4096).collect();
    let closed = h
        .get("range")
        .and_then(|v| v.to_str().ok())
        .and_then(|r| r.strip_prefix("bytes="))
        .and_then(|r| r.split_once('-'))
        .and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?)))
        .filter(|(a, b)| a <= b && *b < body.len());
    // Misbehaving parts: 3 names another range, 4 redirects, 5 ignores
    // the range, 6 ends short.
    match (id.as_str(), closed) {
        ("3", Some((a, b))) => {
            return (
                StatusCode::PARTIAL_CONTENT,
                [("content-range", format!("bytes {a}-{b}/9999"))],
                body[a..=b].to_vec(),
            )
                .into_response()
        }
        ("4", _) => {
            return (StatusCode::FOUND, [("location", "http://elsewhere/")]).into_response()
        }
        ("5", _) => return body.into_response(),
        ("6", Some((a, b))) => {
            return (
                StatusCode::PARTIAL_CONTENT,
                [("content-range", format!("bytes {a}-{b}/4096"))],
                body[a..b].to_vec(),
            )
                .into_response();
        }
        _ => {}
    }
    match (h.get("range").and_then(|v| v.to_str().ok()), closed) {
        (Some(_), Some((a, b))) => (
            StatusCode::PARTIAL_CONTENT,
            [
                ("content-range", format!("bytes {a}-{b}/4096")),
                ("content-type", "video/x-matroska".to_owned()),
            ],
            body[a..=b].to_vec(),
        )
            .into_response(),
        (Some(_), None) => (
            StatusCode::RANGE_NOT_SATISFIABLE,
            [("content-range", "bytes */4096")],
        )
            .into_response(),
        (None, _) => ([("content-type", "video/x-matroska")], body).into_response(),
    }
}

async fn serve() -> (String, Fake) {
    let fake = Fake::default();
    let app = Router::new()
        .without_v07_checks()
        .route("/video/:/transcode/universal/decision", get(decision))
        .route("/video/:/transcode/universal/start.m3u8", get(start))
        .route(
            "/video/:/transcode/universal/session/{session}/base/index.m3u8",
            get(index),
        )
        .route(
            "/video/:/transcode/universal/session/{session}/base/{name}",
            get(segment),
        )
        .route("/video/:/transcode/universal/stop", get(stop))
        .route("/:/timeline", get(timeline))
        .route("/transcode/sessions", get(sessions))
        .route("/status/sessions", get(status))
        .route("/library/parts/{id}/{stamp}/{file}", get(part))
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    (format!("http://{addr}"), fake)
}

fn client(base: &str) -> PmsClient {
    PmsClient::new(
        &ClientInfo {
            client_identifier: "fixture-client".into(),
            product: "Cinema".into(),
            version: "0.0.0".into(),
            platform: "Linux".into(),
            device_name: "Cinema".into(),
        },
        &ServerTarget {
            base_url: base.to_owned(),
            resolve: None,
            class: ConnectionClass::Local,
        },
        std::time::Duration::from_secs(5),
    )
    .expect("client")
}

fn token() -> PlexToken {
    PlexToken::new("server-token").expect("token")
}

fn params() -> PlaybackParams {
    PlaybackParams {
        rating_key: "2".into(),
        media_index: 0,
        part_index: 0,
        direct_play: None,
        direct_stream: false,
        max_width: 1280,
        max_height: 720,
        max_video_bitrate_kbps: 3000,
        audio_stream_id: None,
        subtitles: SubtitleChoice::None,
    }
}

fn viewer() -> IpAddr {
    "198.51.100.7".parse().expect("addr")
}

#[tokio::test]
async fn a_transcode_session_runs_from_decision_to_stop() {
    let (base, fake) = serve().await;
    let pms = client(&base);
    let wire = SessionWire::new(SESSION, Some(viewer())).expect("wire");

    let DecisionOutcome::Accepted(decision) = pms
        .decision(&token(), &wire, &params())
        .await
        .expect("decision")
    else {
        panic!("transcode accepted");
    };
    assert_eq!(decision.general_code, 1001);
    let subtitle = decision
        .streams
        .iter()
        .find(|s| s.stream_type == 3)
        .expect("subtitle listed");
    assert_eq!(subtitle.decision.as_deref(), Some("ignore"));
    assert_eq!(decision.delivery, Delivery::Transcode);
    assert_eq!(decision.duration_ms, Some(360021));
    assert_eq!(decision.video_codec.as_deref(), Some("h264"));
    assert!(decision.streams.iter().any(|s| s.stream_type == 2));

    let master = pms
        .start_master(&token(), &wire, &params())
        .await
        .expect("master");
    assert!(master.contains(&format!("session/{SESSION}/base/index.m3u8")));
    let index = pms.session_index(&token(), &wire).await.expect("index");
    assert!(index.contains("00000.ts") && index.contains("#EXT-X-ENDLIST"));

    let mut seg = pms.segment(&token(), &wire, 3).await.expect("segment");
    assert_eq!(seg.header("content-type"), Some("video/mp2t"));
    let mut total = 0;
    while let Some(chunk) = seg.next_chunk().await.expect("chunk") {
        total += chunk.len();
    }
    assert_eq!(total, 188 * 4);

    pms.timeline(&token(), &wire, "2", TimelineState::Playing, 5000, 360021)
        .await
        .expect("timeline");
    let listed = pms.transcode_sessions(&token()).await.expect("sessions");
    assert_eq!(listed.len(), 1);
    assert!(listed[0].max_offset_available.is_some());

    assert_eq!(
        pms.stop(&token(), &wire).await.expect("stop"),
        StopOutcome::Stopped
    );
    assert_eq!(
        pms.stop(&token(), &wire).await.expect("stop again"),
        StopOutcome::Absent
    );

    let seen = fake.seen.lock().expect("lock").clone();
    for (uri, h) in &seen {
        assert!(!uri.contains("server-token"), "token never in a URL: {uri}");
        assert_eq!(h.get("x-plex-token").expect("token header"), "server-token");
        if uri.starts_with("/transcode/sessions") {
            continue;
        }
        assert_eq!(
            h.get("x-forwarded-for").expect("viewer address"),
            "198.51.100.7",
            "every session request forwards the viewer: {uri}"
        );
        assert!(
            uri.contains(SESSION),
            "every session request names it: {uri}"
        );
    }
    let decision_uri = &seen[0].0;
    assert!(decision_uri.contains("offset=0"), "{decision_uri}");
    assert!(!decision_uri.contains("location="), "{decision_uri}");
    assert!(decision_uri.contains("directPlay=0"), "{decision_uri}");
}

#[tokio::test]
async fn a_remote_refusal_is_final_and_typed() {
    let (base, _) = serve().await;
    let pms = client(&base);
    let wire = SessionWire::new(SESSION, Some(PUBLIC.parse().expect("addr"))).expect("wire");
    assert_eq!(
        pms.decision(&token(), &wire, &params())
            .await
            .expect("decision"),
        DecisionOutcome::RemoteNotAllowed
    );
    let err = pms
        .part(
            &token(),
            &wire,
            "/library/parts/2/1796338723/file.mkv",
            None,
            false,
        )
        .await
        .expect_err("part bytes refused");
    assert!(matches!(err, PmsError::Forbidden), "{err:?}");
}

#[tokio::test]
async fn direct_play_is_offered_with_a_profile_and_bytes_keep_range_semantics() {
    let (base, fake) = serve().await;
    let pms = client(&base);
    let wire = SessionWire::new(SESSION, None).expect("wire");
    let mut p = params();
    p.direct_play = Some(DirectPlayProfile {
        container: "mkv".into(),
        video_codecs: vec!["h264".into()],
        audio_codecs: vec!["aac".into(), "eac3".into()],
    });
    let DecisionOutcome::Accepted(decision) =
        pms.decision(&token(), &wire, &p).await.expect("decision")
    else {
        panic!("direct play accepted");
    };
    assert_eq!(decision.delivery, Delivery::DirectPlay);
    let (uri, _) = fake.seen.lock().expect("lock")[0].clone();
    assert!(uri.contains("add-direct-play-profile"), "{uri}");

    let key = "/library/parts/2/1796338723/file.mkv";
    let mut ranged = pms
        .part(&token(), &wire, key, Some("bytes=0-1023"), false)
        .await
        .expect("range");
    assert_eq!(ranged.status(), 206);
    assert_eq!(ranged.header("content-range"), Some("bytes 0-1023/4096"));
    let mut n = 0;
    while let Some(c) = ranged.next_chunk().await.expect("chunk") {
        n += c.len();
    }
    assert_eq!(n, 1024);
    let outside = pms
        .part(&token(), &wire, key, Some("bytes=9000-"), false)
        .await
        .expect("416 is an answer");
    assert_eq!(outside.status(), 416);
    assert!(pms
        .part(&token(), &wire, "/library/parts/2/../../x", None, false)
        .await
        .is_err());
    let (uri, _) = fake
        .seen
        .lock()
        .expect("lock")
        .last()
        .cloned()
        .expect("seen");
    assert!(
        uri.contains(&format!("X-Plex-Session-Identifier={SESSION}")),
        "{uri}"
    );
}

#[tokio::test]
async fn a_master_naming_another_session_is_refused() {
    let (base, _) = serve().await;
    let pms = client(&base);
    let wire = SessionWire::new(SESSION, None).expect("wire");
    let mut p = params();
    p.rating_key = "3".into();
    assert!(matches!(
        pms.start_master(&token(), &wire, &p).await,
        Err(PmsError::Protocol(_))
    ));
}

#[tokio::test]
async fn subtitles_are_burned_or_refused_never_left_as_a_separate_stream() {
    let (base, fake) = serve().await;
    let pms = client(&base);
    let wire = SessionWire::new(SESSION, None).expect("wire");
    let mut p = params();
    p.subtitles = SubtitleChoice::Burn(5);
    let DecisionOutcome::Accepted(decision) =
        pms.decision(&token(), &wire, &p).await.expect("decision")
    else {
        panic!("burn accepted");
    };
    assert!(decision
        .streams
        .iter()
        .any(|s| s.id == 5 && s.decision.as_deref() == Some("burn")));
    let (uri, _) = fake
        .seen
        .lock()
        .expect("lock")
        .last()
        .cloned()
        .expect("seen");
    assert!(
        uri.contains("subtitles=burn") && uri.contains("subtitleStreamID=5"),
        "{uri}"
    );

    // A subtitle stream that does not exist cannot be burned.
    p.subtitles = SubtitleChoice::Burn(99);
    assert!(matches!(
        pms.decision(&token(), &wire, &p).await,
        Err(PmsError::Protocol(_))
    ));
    // Plex sending a subtitle as its own stream is refused.
    let mut q = params();
    q.rating_key = "4".into();
    assert!(matches!(
        pms.decision(&token(), &wire, &q).await,
        Err(PmsError::Protocol(_))
    ));
}

#[tokio::test]
async fn the_owner_reads_how_plex_classified_a_session() {
    let (base, _) = serve().await;
    let pms = client(&base);
    let wire = SessionWire::new(SESSION, None).expect("wire");
    let found = pms
        .session_location(&token(), &wire)
        .await
        .expect("status")
        .expect("listed");
    assert_eq!(found.location.as_deref(), Some("wan"));
    assert_eq!(found.local, Some(false));
    let other = SessionWire::new("11111111-2222-4333-8444-555555555555", None).expect("wire");
    assert!(pms
        .session_location(&token(), &other)
        .await
        .expect("status")
        .is_none());
}

/// A token Plex no longer accepts (401) and a request Plex refuses to a
/// token it accepts (403) stay apart on every call: bodies (stop, timeline,
/// the owner's status) and streams (segments) alike. Only the first is a
/// rejected sign-in.
#[tokio::test]
async fn a_rejected_token_and_a_refused_request_stay_distinct() {
    async fn refuse(h: HeaderMap) -> Response {
        match h.get("x-plex-token").and_then(|v| v.to_str().ok()) {
            Some("revoked") => StatusCode::UNAUTHORIZED.into_response(),
            _ => StatusCode::FORBIDDEN.into_response(),
        }
    }
    let app = Router::new()
        .without_v07_checks()
        .route(
            "/video/:/transcode/universal/session/{session}/base/{name}",
            get(refuse),
        )
        .route("/video/:/transcode/universal/stop", get(refuse))
        .route("/:/timeline", get(refuse))
        .route("/status/sessions", get(refuse));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    let pms = client(&format!("http://{addr}"));
    let wire = SessionWire::new(SESSION, None).expect("wire");
    for (token, unauthorized) in [("revoked", true), ("shared", false)] {
        let token = PlexToken::new(token).expect("token");
        let expected = |error: &PmsError| {
            if unauthorized {
                matches!(error, PmsError::Unauthorized)
            } else {
                matches!(error, PmsError::Forbidden)
            }
        };
        let Err(segment) = pms.segment(&token, &wire, 0).await else {
            panic!("segment refused");
        };
        assert!(expected(&segment), "{segment:?}");
        let stop = pms.stop(&token, &wire).await.expect_err("stop refused");
        assert!(expected(&stop), "{stop:?}");
        let timeline = pms
            .timeline(&token, &wire, "2", TimelineState::Playing, 0, 1000)
            .await
            .expect_err("timeline refused");
        assert!(expected(&timeline), "{timeline:?}");
        let status = pms
            .session_location(&token, &wire)
            .await
            .expect_err("status refused");
        assert!(expected(&status), "{status:?}");
    }
}

#[tokio::test]
async fn a_direct_play_decision_names_the_part_plex_chose() {
    let (base, _) = serve().await;
    let pms = client(&base);
    let wire = SessionWire::new(SESSION, None).expect("wire");
    let mut p = params();
    p.direct_play = Some(DirectPlayProfile {
        container: "mkv".into(),
        video_codecs: vec!["h264".into()],
        audio_codecs: vec!["aac".into()],
    });
    let DecisionOutcome::Accepted(decision) =
        pms.decision(&token(), &wire, &p).await.expect("decision")
    else {
        panic!("direct play accepted");
    };
    assert_eq!(decision.delivery, Delivery::DirectPlay);
    // Written as strings in the decision, read as the ids they are.
    assert_eq!((decision.media_id, decision.part_id), (Some(2), Some(2)));
    assert_eq!(
        decision.part_key.as_deref(),
        Some("/library/parts/2/1796338723/file.mkv")
    );
    assert_eq!(decision.part_size, Some(236_523_074));
    // A transcode decision names its part too.
    let DecisionOutcome::Accepted(hls) = pms
        .decision(&token(), &wire, &params())
        .await
        .expect("decision")
    else {
        panic!("transcode accepted");
    };
    assert_ne!(hls.delivery, Delivery::DirectPlay);
}

#[tokio::test]
async fn part_reads_carry_the_session_and_the_viewer_never_the_token_in_the_url() {
    let (base, fake) = serve().await;
    let pms = client(&base);
    let wire = SessionWire::new(SESSION, Some(viewer())).expect("wire");
    let key = "/library/parts/2/1796338723/file.mkv";
    let mut body = pms
        .part_range(&token(), &wire, key, 10, 1033, 4096)
        .await
        .expect("closed range");
    assert_eq!(body.status(), 206);
    let mut bytes = Vec::new();
    while let Some(chunk) = body.next_chunk().await.expect("chunk") {
        bytes.extend_from_slice(&chunk);
    }
    let expected: Vec<u8> = (0u8..=255).cycle().skip(10).take(1024).collect();
    assert_eq!(bytes, expected);
    let _ = pms
        .part(&token(), &wire, key, Some("bytes=0-1023"), false)
        .await
        .expect("relayed range");
    for (uri, headers) in fake.seen.lock().expect("lock").iter() {
        assert!(
            uri.contains(&format!("X-Plex-Session-Identifier={SESSION}")),
            "{uri}"
        );
        assert!(!uri.contains("server-token"), "{uri}");
        assert_eq!(
            headers.get("x-plex-token").map(|v| v.as_bytes()),
            Some(&b"server-token"[..])
        );
        assert_eq!(
            headers.get("x-forwarded-for").map(|v| v.as_bytes()),
            Some(viewer().to_string().as_bytes())
        );
    }
    let ranges: Vec<_> = fake
        .seen
        .lock()
        .expect("lock")
        .iter()
        .map(|(_, h)| h.get("range").cloned())
        .collect();
    assert_eq!(
        ranges[0].as_ref().map(|v| v.as_bytes()),
        Some(&b"bytes=10-1033"[..])
    );
}

#[tokio::test]
async fn a_part_range_is_exactly_the_range_asked_or_an_error() {
    let (base, _) = serve().await;
    let pms = client(&base);
    let wire = SessionWire::new(SESSION, None).expect("wire");
    let part = |id: u32| format!("/library/parts/{id}/1796338723/file.mkv");
    // Bounds are checked before Plex is asked.
    for (start, end, length) in [
        (5, 4, 4096),
        (0, 4096, 4096),
        (0, plurx_plex::playback::MAX_PART_RANGE_BYTES, u64::MAX),
    ] {
        assert!(matches!(
            pms.part_range(&token(), &wire, &part(2), start, end, length)
                .await,
            Err(PmsError::Protocol(_))
        ));
    }
    // Another range, a redirect, the whole file and a short body are each
    // an error, never bytes.
    let err = pms
        .part_range(&token(), &wire, &part(3), 0, 99, 4096)
        .await
        .expect_err("another length");
    assert!(matches!(err, PmsError::Protocol(_)), "{err:?}");
    let err = pms
        .part_range(&token(), &wire, &part(4), 0, 99, 4096)
        .await
        .expect_err("redirect");
    assert!(matches!(err, PmsError::Status(302)), "{err:?}");
    let err = pms
        .part_range(&token(), &wire, &part(5), 0, 99, 4096)
        .await
        .expect_err("whole file");
    assert!(matches!(err, PmsError::Status(200)), "{err:?}");
    // A short body announced by its length is refused at its head (one
    // that announces none fails at its end: the unit test in `playback`).
    let err = pms
        .part_range(&token(), &wire, &part(6), 0, 99, 4096)
        .await
        .expect_err("short");
    assert!(matches!(err, PmsError::Protocol(_)), "{err:?}");
    // A remote viewer's part is refused with Plex's remote-pass answer
    // (F31): only that body is the entitlement refusal.
    let remote = SessionWire::new(SESSION, Some(PUBLIC.parse().expect("addr"))).expect("wire");
    let err = pms
        .part_range(&token(), &remote, &part(2), 0, 99, 4096)
        .await
        .expect_err("refused");
    assert!(matches!(err, PmsError::Forbidden), "{err:?}");
    // Even for a one-byte range, the refusal's body is read whole.
    let err = pms
        .part_range(&token(), &remote, &part(2), 0, 0, 4096)
        .await
        .expect_err("refused");
    assert!(matches!(err, PmsError::Forbidden), "{err:?}");
    // Any other 403 is no remote refusal; a 503 (F36) is a status.
    let err = pms
        .part_range(&token(), &wire, &part(7), 0, 99, 4096)
        .await
        .expect_err("bare 403");
    assert!(matches!(err, PmsError::Status(403)), "{err:?}");
    let err = pms
        .part_range(&token(), &wire, &part(8), 0, 99, 4096)
        .await
        .expect_err("503");
    assert!(matches!(err, PmsError::Status(503)), "{err:?}");
}

#[tokio::test]
async fn a_direct_ask_plex_will_not_play_directly_is_direct_unavailable() {
    let (base, _) = serve().await;
    let pms = client(&base);
    let wire = SessionWire::new(SESSION, None).expect("wire");
    let mut p = params();
    p.direct_play = Some(DirectPlayProfile {
        container: "mkv".into(),
        video_codecs: vec!["h264".into()],
        audio_codecs: vec!["aac".into()],
    });
    for (item, code) in [("5", 3000), ("6", 3001)] {
        p.rating_key = item.into();
        assert_eq!(
            pms.decision(&token(), &wire, &p).await.expect("decision"),
            DecisionOutcome::DirectUnavailable { code },
            "item {item}"
        );
    }
    // No bitrate cap below the file, the file's own frame: 1000 (F35).
    p.rating_key = "7".into();
    let DecisionOutcome::Accepted(direct) =
        pms.decision(&token(), &wire, &p).await.expect("decision")
    else {
        panic!("direct play accepted");
    };
    assert_eq!(direct.delivery, Delivery::DirectPlay);
    // The same answers to an HLS ask are Plex's transcode: only a direct
    // ask reads the direct-play code (the no-profile decision carries 3000).
    let DecisionOutcome::Accepted(hls) = pms
        .decision(&token(), &wire, &params())
        .await
        .expect("decision")
    else {
        panic!("transcode accepted");
    };
    assert_ne!(hls.delivery, Delivery::DirectPlay);
}

#[tokio::test]
async fn a_direct_play_is_listed_by_its_session_id() {
    async fn listed() -> Response {
        json(fixture("status-sessions-direct.json").replace(DIRECT_STATUS_SESSION, SESSION))
    }
    let app = Router::new()
        .without_v07_checks()
        .route("/status/sessions", get(listed));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    let pms = client(&format!("http://{addr}"));
    let wire = SessionWire::new(SESSION, None).expect("wire");
    // F29, F37: listed with no transcode, by `Session.id`; `wan` even for a
    // LAN player.
    let found = pms
        .session_location(&token(), &wire)
        .await
        .expect("status")
        .expect("listed");
    assert_eq!(found.location.as_deref(), Some("wan"));
    assert_eq!(found.local, Some(false));
    let other = SessionWire::new("11111111-2222-4333-8444-555555555555", None).expect("wire");
    assert!(pms
        .session_location(&token(), &other)
        .await
        .expect("status")
        .is_none());
}
