//! Plex Media Server client against a loopback fake serving scrubbed T0
//! captures (`tests/fixtures/pms`).

use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use plurx_plex::net::ConnectionClass;
use plurx_plex::pms::{select_connection, ListQuery, ListSort};
use plurx_plex::{ClientInfo, PlexToken, PmsClient, PmsError, ServerTarget};

const SERVER: &str = "0123456789abcdef0123456789abcdef01234567";

fn fixture(name: &str) -> String {
    let path = format!(
        "{}/tests/fixtures/pms/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// A non-JSON capture (`tests/fixtures/pms/{name}`), whole file name.
fn text_fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/pms/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

type Seen = Arc<Mutex<Vec<(String, HeaderMap)>>>;

#[derive(Clone)]
struct Fake {
    seen: Seen,
    identity: &'static str,
}

fn json(body: String) -> Response {
    ([("content-type", "application/json")], body).into_response()
}

fn record(f: &Fake, uri: &Uri, h: &HeaderMap) {
    f.seen
        .lock()
        .expect("lock")
        .push((uri.to_string(), h.clone()));
}

fn authorized(h: &HeaderMap) -> bool {
    h.get("x-plex-token").is_some_and(|v| v == "server-token")
}

async fn identity(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    record(&f, &uri, &h);
    json(fixture("identity").replace(SERVER, f.identity))
}

async fn sections(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    record(&f, &uri, &h);
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    json(fixture("sections-A"))
}

async fn all(State(f): State<Fake>, Path(key): Path<String>, uri: Uri, h: HeaderMap) -> Response {
    record(&f, &uri, &h);
    json(fixture(if key == "1" {
        "section-movie-all"
    } else {
        "section-show-all"
    }))
}

async fn metadata(
    State(f): State<Fake>,
    Path(keys): Path<String>,
    uri: Uri,
    h: HeaderMap,
) -> Response {
    record(&f, &uri, &h);
    match keys.as_str() {
        "1" => json(fixture("metadata-movie-1")),
        "2" => json(fixture("metadata-movie-2")),
        "1,2" => json(fixture("metadata-batch")),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn children(
    State(f): State<Fake>,
    Path(key): Path<String>,
    uri: Uri,
    h: HeaderMap,
) -> Response {
    record(&f, &uri, &h);
    json(fixture(if key == "3" {
        "children-show"
    } else {
        "children-season"
    }))
}

async fn photo(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    record(&f, &uri, &h);
    (
        [("content-type", "image/jpeg")],
        vec![0xff, 0xd8, 0xff, 0xd9],
    )
        .into_response()
}

async fn serve(identity_id: &'static str) -> (String, Seen) {
    let seen: Seen = Arc::default();
    let app = Router::new()
        .without_v07_checks()
        .route("/identity", get(identity))
        .route("/library/sections", get(sections))
        .route("/library/sections/{key}/all", get(all))
        .route("/library/metadata/{keys}", get(metadata))
        .route("/library/metadata/{key}/children", get(children))
        .route("/photo/:/transcode", get(photo))
        .with_state(Fake {
            seen: seen.clone(),
            identity: identity_id,
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    (format!("http://{addr}"), seen)
}

fn info() -> ClientInfo {
    ClientInfo {
        client_identifier: "fixture-client".into(),
        product: "Cinema".into(),
        version: "0.0.0".into(),
        platform: "Linux".into(),
        device_name: "Cinema".into(),
    }
}

fn target(base: &str, class: ConnectionClass) -> ServerTarget {
    ServerTarget {
        base_url: base.to_owned(),
        resolve: None,
        class,
    }
}

fn token() -> PlexToken {
    PlexToken::new("server-token").expect("token")
}

#[tokio::test]
async fn reads_sections_lists_items_and_details() {
    let (base, seen) = serve(SERVER).await;
    let client = PmsClient::new(
        &info(),
        &target(&base, ConnectionClass::Local),
        std::time::Duration::from_secs(5),
    )
    .expect("client");

    let sections = client.sections(&token()).await.expect("sections");
    assert_eq!(
        sections
            .iter()
            .map(|s| (s.key.as_str(), s.kind.as_str()))
            .collect::<Vec<_>>(),
        [("1", "movie"), ("2", "show")]
    );
    assert!(sections.iter().all(|s| s.uuid.is_some()));
    let wrong = PlexToken::new("other").expect("token");
    assert!(matches!(
        client.sections(&wrong).await,
        Err(PmsError::Unauthorized)
    ));

    let page = client
        .section_items(
            &token(),
            &ListQuery {
                section: "1",
                plex_type: 1,
                sort: ListSort::AddedDesc,
                title: Some("spike"),
                start: 0,
                size: 50,
            },
        )
        .await
        .expect("movies");
    assert_eq!(page.total_size, Some(2));
    assert_eq!(page.items.len(), 2);
    assert!(page.section_uuid.is_some());
    let (uri, headers) = seen.lock().expect("lock").last().cloned().expect("request");
    assert!(
        uri.contains("type=1")
            && uri.contains("sort=addedAt%3Adesc")
            && uri.contains("title=spike"),
        "{uri}"
    );
    assert_eq!(headers.get("x-plex-container-start").expect("start"), "0");
    assert_eq!(headers.get("x-plex-container-size").expect("size"), "50");
    assert_eq!(
        headers.get("x-plex-client-identifier").expect("client"),
        "fixture-client"
    );
    assert!(
        !uri.contains("server-token"),
        "the token is a header, never in the URL"
    );

    let item = client
        .item(&token(), "2")
        .await
        .expect("item")
        .expect("present");
    let movie = &item.items[0];
    assert_eq!(movie.kind, "movie");
    assert_eq!(movie.chapters.len(), 2);
    let part = &movie.media[0].parts[0];
    assert_eq!(
        part.streams
            .iter()
            .map(|s| s.stream_type)
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    let hdr = client
        .item(&token(), "1")
        .await
        .expect("item")
        .expect("present");
    let video = &hdr.items[0].media[0].parts[0].streams[0];
    assert_eq!(video.color_trc.as_deref(), Some("smpte2084"));
    assert_eq!(video.bit_depth, Some(10));
    assert!(client
        .item(&token(), "999")
        .await
        .expect("missing")
        .is_none());
    assert!(matches!(
        client.item(&token(), "1/../2").await,
        Err(PmsError::Protocol(_))
    ));

    let batch = client.items(&token(), &["1", "2"]).await.expect("batch");
    assert_eq!(
        batch
            .iter()
            .map(|m| m.rating_key.as_str())
            .collect::<Vec<_>>(),
        ["1", "2"]
    );

    let aac = batch[1].media[0].parts[0]
        .streams
        .iter()
        .find(|s| s.stream_type == 2 && s.codec.as_deref() == Some("aac"))
        .expect("captured AAC stream");
    assert_eq!(aac.profile.as_deref(), Some("lc"));
    assert_eq!(aac.audio_channel_layout.as_deref(), Some("stereo"));
    assert_eq!(aac.sampling_rate, Some(48000));

    let seasons = client
        .children(&token(), "3", 0, 50)
        .await
        .expect("seasons");
    assert_eq!(seasons.items[0].kind, "season");
    let episodes = client
        .children(&token(), "4", 0, 1)
        .await
        .expect("episodes");
    assert_eq!(episodes.items[0].kind, "episode");
    assert_eq!(episodes.total_size, Some(2));

    let (bytes, kind) = client
        .artwork(&token(), "1", "thumb", 1796340090, 300, 450)
        .await
        .expect("art");
    assert_eq!(bytes, [0xff, 0xd8, 0xff, 0xd9]);
    assert_eq!(kind.as_deref(), Some("image/jpeg"));
    let (uri, _) = seen.lock().expect("lock").last().cloned().expect("request");
    assert!(
        uri.contains("url=%2Flibrary%2Fmetadata%2F1%2Fthumb%2F1796340090"),
        "{uri}"
    );
    assert!(matches!(
        client.artwork(&token(), "1", "../x", 1, 1, 1).await,
        Err(PmsError::Protocol(_))
    ));
}

#[tokio::test]
async fn selects_the_best_connection_that_is_the_named_server() {
    let (right, seen) = serve(SERVER).await;
    let (impostor, _) = serve("ffffffffffffffffffffffffffffffffffffffff").await;
    // Nothing listens on a freshly closed port.
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        format!("http://{}", l.local_addr().expect("addr"))
    };
    let chosen = select_connection(
        &info(),
        vec![
            target(&impostor, ConnectionClass::Local),
            target(&closed, ConnectionClass::Local),
            target(&right, ConnectionClass::Remote),
        ],
        SERVER,
    )
    .await
    .expect("a working connection");
    assert_eq!(chosen.base_url, right);
    // Identity is probed without a token.
    let probes = seen.lock().expect("lock").clone();
    assert!(probes
        .iter()
        .all(|(uri, h)| uri == "/identity" && h.get("x-plex-token").is_none()));

    let none = select_connection(
        &info(),
        vec![target(&impostor, ConnectionClass::Local)],
        SERVER,
    )
    .await;
    assert!(matches!(none, Err(PmsError::WrongServer)));
}

/// T4c capture: a shared viewer's own server token reads the same section
/// pages, items and batches as the owner's, with an extra field
/// (`UltraBlurColors`) the parsers ignore; a ratingKey the token cannot see
/// answers 404 with an HTML body, which is "absent", never parsed.
#[tokio::test]
async fn a_shared_viewers_token_reads_the_same_shapes_and_an_unseen_item_is_absent() {
    async fn shared(Path(keys): Path<String>) -> Response {
        match keys.as_str() {
            "1" => json(fixture("t4c-metadata-movie-1-Bs")),
            "1,2" => json(fixture("t4c-metadata-batch-Bs")),
            _ => (
                StatusCode::NOT_FOUND,
                [("content-type", "text/html")],
                "<html><head><title>Not Found</title></head><body><h1>404 Not Found</h1></body></html>",
            )
                .into_response(),
        }
    }
    for name in [
        "t4c-section-movie-page-Bs",
        "t4c-metadata-movie-1-Bs",
        "t4c-metadata-batch-Bs",
    ] {
        assert!(fixture(name).contains("UltraBlurColors"), "{name}");
    }
    let app = Router::new()
        .without_v07_checks()
        .route(
            "/library/sections",
            get(|| async { json(fixture("sections-B")) }),
        )
        .route(
            "/library/sections/{key}/all",
            get(|| async { json(fixture("t4c-section-movie-page-Bs")) }),
        )
        .route("/library/metadata/{keys}", get(shared));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    let base = format!("http://{addr}");
    let client = PmsClient::new(
        &info(),
        &target(&base, ConnectionClass::Local),
        std::time::Duration::from_secs(5),
    )
    .expect("client");
    let token = PlexToken::new("viewer-server-token").expect("token");
    let sections = client.sections(&token).await.expect("sections");
    assert_eq!(sections.len(), 2);
    let page = client
        .section_items(
            &token,
            &ListQuery {
                section: "1",
                plex_type: 1,
                sort: ListSort::AddedDesc,
                title: None,
                start: 0,
                size: 50,
            },
        )
        .await
        .expect("page");
    assert_eq!(page.total_size, Some(2));
    assert_eq!(page.items.len(), 2);
    let item = client
        .item(&token, "1")
        .await
        .expect("item")
        .expect("present");
    assert_eq!(item.items[0].rating_key, "1");
    let batch = client.items(&token, &["1", "2"]).await.expect("batch");
    assert_eq!(batch.len(), 2);
    assert!(client.item(&token, "7").await.expect("absent").is_none());
}

/// T4d: the token's own view state on an item, and the scrobble and
/// unscrobble calls, from shared viewer B's T6 captures (`t4d-*-Bs`): a
/// partial stop, then a scrobble, another, an unscrobble, a 97 % stop
/// Plex counted on its own and a scrobble after it. Plex answers a mark
/// with 200 and an empty body (F21, F22), and one on a key the token
/// cannot see with an HTML 404 (F24).
#[tokio::test]
async fn view_state_and_scrobbles_are_the_tokens_own() {
    type Marks = Arc<Mutex<Vec<(String, String)>>>;
    async fn mark(State(marks): State<Marks>, uri: Uri, h: HeaderMap) -> Response {
        let token = h
            .get("x-plex-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        marks
            .lock()
            .expect("lock")
            .push((uri.to_string(), token.clone()));
        if uri.query().is_some_and(|q| q.starts_with("key=999999&")) {
            return (
                StatusCode::NOT_FOUND,
                [("content-type", "text/html")],
                text_fixture("t4d-15-scrobble-missing-Bs.txt"),
            )
                .into_response();
        }
        match token.as_str() {
            "viewer-server-token" => StatusCode::OK.into_response(),
            "forbidden-token" => StatusCode::FORBIDDEN.into_response(),
            "broken-token" => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            _ => StatusCode::UNAUTHORIZED.into_response(),
        }
    }
    let viewed = fixture("t4d-04-partial-Bs");
    let marks: Marks = Arc::default();
    let app = Router::new()
        .without_v07_checks()
        .route(
            "/library/metadata/{keys}",
            get(move |Path(keys): Path<String>| {
                let viewed = viewed.clone();
                async move {
                    match keys.as_str() {
                        "2" => json(viewed),
                        _ => json(fixture("t4c-metadata-movie-1-Bs")),
                    }
                }
            }),
        )
        .route("/:/scrobble", get(mark))
        .route("/:/unscrobble", get(mark))
        .with_state(marks.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    let client = PmsClient::new(
        &info(),
        &target(&format!("http://{addr}"), ConnectionClass::Local),
        std::time::Duration::from_secs(5),
    )
    .expect("client");
    let viewer = PlexToken::new("viewer-server-token").expect("token");

    // The view fields (F20): milliseconds for the offset, seconds for the
    // time, and no `viewCount` at all after a partial stop.
    let item = client
        .item(&viewer, "2")
        .await
        .expect("item")
        .expect("present");
    let m = &item.items[0];
    assert_eq!(
        (m.view_offset, m.view_count, m.last_viewed_at, m.duration),
        (Some(108_006), None, Some(1_796_733_414), Some(360_021))
    );
    // Each later capture: a scrobble counts and clears the offset, a
    // repeat counts again (F22), an unscrobble clears all three, Plex's own
    // count at 97 % is 1, and the explicit scrobble after it made 2 (F23).
    for (name, expected) in [
        (
            "t4d-06-after-scrobble-Bs",
            (None, Some(1), Some(1_796_733_415)),
        ),
        (
            "t4d-08-after-scrobble-again-Bs",
            (None, Some(2), Some(1_796_733_415)),
        ),
        ("t4d-10-after-unscrobble-Bs", (None, None, None)),
        ("t4d-12-after-auto-Bs", (None, Some(1), Some(1_796_733_415))),
        (
            "t4d-14-after-explicit-Bs",
            (None, Some(2), Some(1_796_733_415)),
        ),
    ] {
        let body: serde_json::Value = serde_json::from_str(&fixture(name)).expect(name);
        let m: plurx_plex::pms::Metadata =
            serde_json::from_value(body["MediaContainer"]["Metadata"][0].clone()).expect(name);
        assert_eq!(
            (m.view_offset, m.view_count, m.last_viewed_at),
            expected,
            "{name}"
        );
    }
    // Never watched: the fields are absent, and still parse.
    let fresh = client
        .item(&viewer, "1")
        .await
        .expect("item")
        .expect("present");
    let m = &fresh.items[0];
    assert_eq!(
        (m.view_offset, m.view_count, m.last_viewed_at),
        (None, None, None)
    );

    // Scrobble and unscrobble: the library identifier and the rating key,
    // any 2xx is done, and 401 and 403 stay apart.
    client.scrobble(&viewer, "1").await.expect("scrobble");
    client.unscrobble(&viewer, "1").await.expect("unscrobble");
    let seen = marks.lock().expect("lock").clone();
    assert_eq!(
        seen,
        [
            (
                "/:/scrobble?key=1&identifier=com.plexapp.plugins.library".to_owned(),
                "viewer-server-token".to_owned()
            ),
            (
                "/:/unscrobble?key=1&identifier=com.plexapp.plugins.library".to_owned(),
                "viewer-server-token".to_owned()
            ),
        ]
    );
    let rejected = PlexToken::new("rejected-token").expect("token");
    assert!(matches!(
        client.scrobble(&rejected, "1").await,
        Err(PmsError::Unauthorized)
    ));
    let forbidden = PlexToken::new("forbidden-token").expect("token");
    assert!(matches!(
        client.unscrobble(&forbidden, "1").await,
        Err(PmsError::Forbidden)
    ));
    let broken = PlexToken::new("broken-token").expect("token");
    assert!(matches!(
        client.scrobble(&broken, "1").await,
        Err(PmsError::Status(500))
    ));
    // A key the token cannot see: Plex's HTML 404 (F24).
    assert!(matches!(
        client.scrobble(&viewer, "999999").await,
        Err(PmsError::NotFound)
    ));
    // A key Plex never writes is refused before anything is sent.
    let before = marks.lock().expect("lock").len();
    assert!(matches!(
        client.scrobble(&viewer, "1&key=2").await,
        Err(PmsError::Protocol(_))
    ));
    assert_eq!(marks.lock().expect("lock").len(), before);
}
