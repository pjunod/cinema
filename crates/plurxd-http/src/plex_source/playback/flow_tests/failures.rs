//! T5: why a Plex import fails reaches the viewer, in neutral words on the
//! generic codes and as the Start's own code for a dead import token
//! (A-30C5F960, A-29363311), and a rejected import token is left where its
//! administrator sees it.

use super::decision::decide;
use super::*;
use crate::plex_source::account::TOKEN_REJECTED_VIEWER;

/// A catalogue page of the harness's Movies library.
async fn browse(h: &Harness) -> (StatusCode, Value, Option<&'static str>) {
    let uri = format!("/api/v1/shared/imports/{}/libraries/1/items", h.import);
    let (status, _, bytes, code) = h.call(Method::GET, &uri, VIEWER, &[], None).await;
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        code,
    )
}

async fn record_stamp(h: &Harness) -> i64 {
    h.state()
        .store
        .plex_import(h.import)
        .await
        .expect("record")
        .expect("present")
        .updated_at_ms
}

#[tokio::test]
async fn a_dead_import_token_is_the_starts_own_refusal_and_marks_the_import() {
    let h = harness().await;
    let stamp = record_stamp(&h).await;
    h.pms
        .refused
        .lock()
        .expect("refused")
        .insert(SERVER_TOKEN.into(), StatusCode::UNAUTHORIZED);
    // The decision runs before every Start: it says the import's sign-in is
    // gone, never that the server is unreachable.
    let (status, body, code) = decide(&h, "").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(code, Some("sharing_plex_token_rejected"));
    assert_eq!(body["message"], json!(TOKEN_REJECTED_VIEWER));
    assert!(body.get("reason").is_none(), "{body}");
    // The administrator sees it on the import until a refresh.
    assert!(h.state().sharing.plex.token_rejected(h.import, stamp));
    assert!(!h.state().sharing.plex.token_rejected(h.import, stamp + 1));
    let (status, body, code) = h.start(VIEWER, &start_request("dead-import")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(code, Some("sharing_plex_token_rejected"));
    // Browsing is the generic surface: its own code, a neutral reason.
    let (status, body, code) = browse(&h).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(code, Some("sharing_source_unavailable"));
    assert_eq!(body["reason"], json!("source_credentials_rejected"));
    assert!(
        !body["message"].as_str().expect("message").contains("Plex"),
        "{body}"
    );
    assert_eq!(h.unsettled().await, 0, "nothing was started");
    // An accepted read clears the mark. (This fake lists sections but not
    // their items, so the page itself answers unavailable without a reason.)
    h.pms.refused.lock().expect("refused").clear();
    let (_, body, _) = browse(&h).await;
    assert_ne!(
        body["reason"],
        json!("source_credentials_rejected"),
        "{body}"
    );
    assert!(!h.state().sharing.plex.token_rejected(h.import, stamp));
    let (status, body, _) = decide(&h, "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn a_start_plex_accepts_clears_the_rejected_mark() {
    let h = harness().await;
    let stamp = record_stamp(&h).await;
    // The decision folds the sections in once; the Start then reads only
    // the item, so what clears the mark below is Plex accepting the Start.
    let (status, body, _) = decide(&h, "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    h.state().sharing.plex.mark_token_rejected(h.import, stamp);
    let sections = h.pms.asked("/library/sections").len();
    let (status, body, code) = h.start(VIEWER, &start_request("accepted")).await;
    assert_eq!(status, StatusCode::OK, "{code:?} {body}");
    assert_eq!(h.pms.asked("/library/sections").len(), sections);
    assert!(!h.state().sharing.plex.token_rejected(h.import, stamp));
}

#[tokio::test]
async fn an_unreachable_server_is_answered_with_its_neutral_reason() {
    let h = harness().await;
    let stamp = record_stamp(&h).await;
    // A loopback port nothing listens on.
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", closed.local_addr().expect("addr"));
    drop(closed);
    let pin = || {
        h.state().sharing.plex.pin_selection(
            h.import,
            ServerTarget {
                base_url: base.clone(),
                resolve: None,
                class: ConnectionClass::Local,
            },
            stamp,
        )
    };
    pin();
    let (status, body, code) = decide(&h, "").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(code, Some("sharing_decision_unavailable"));
    assert_eq!(body["reason"], json!("source_unreachable"));
    assert_eq!(
        body["message"],
        json!(crate::sharing_client::SourceFailure::Unreachable.sentence())
    );
    pin();
    let (status, body, code) = browse(&h).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(code, Some("sharing_source_unavailable"));
    assert_eq!(body["reason"], json!("source_unreachable"));
    // An unreachable server says nothing about its token.
    assert!(!h.state().sharing.plex.token_rejected(h.import, stamp));
}

/// The viewer's `message` is always this server's own sentence: native apps
/// show it as sent, so no text Plex wrote ever reaches it.
#[tokio::test]
async fn a_plex_refusal_answers_this_servers_sentence_never_plexs_text() {
    let h = harness().await;
    let refused: Value =
        serde_json::from_str(&fixture("pms-playback/decision-remote-refused.json"))
            .expect("fixture");
    let container = &refused["MediaContainer"];
    let plex_texts: Vec<&str> = [
        "generalDecisionText",
        "transcodeDecisionText",
        "directPlayDecisionText",
    ]
    .iter()
    .filter_map(|key| container[*key].as_str())
    .filter(|text| !text.is_empty())
    .collect();
    assert!(
        !plex_texts.is_empty(),
        "the fixture carries Plex's own text"
    );
    let (status, body, code) = h.start(REMOTE, &start_request("plex-text")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(code, Some("sharing_plex_remote_not_allowed"));
    let message = body["message"].as_str().expect("message");
    assert_eq!(
        message,
        "This Plex server does not allow playback away from its home network"
    );
    for text in plex_texts {
        assert!(!message.contains(text), "{message}");
    }
}

/// Everything a scoped subscriber wrote, at every level. Scoped
/// (`set_default`, this thread only), so tests running in parallel neither
/// write here nor lose their own output.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("captured").extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Plan §11: no Plex token reaches a log line or a response body, across
/// the decision, the Start, its media and progress, its end, and the
/// failure paths of a rejected token and an unreachable server.
#[tokio::test]
async fn no_plex_token_reaches_a_log_line_or_a_response() {
    let h = harness().await;
    let logs = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(logs.clone())
        .finish();
    let _scoped = tracing::subscriber::set_default(subscriber);
    // Callsite interest is process-wide. Under `cargo test`, sibling tests
    // install and drop their own scoped subscribers on other threads, and a
    // rebuild racing this one can cache a callsite as uninteresting, so this
    // capture silently misses events and the token checks below pass
    // vacuously. Rebuild with this subscriber live, and again before the
    // failure paths, whose callsites are first hit there.
    tracing::callsite::rebuild_interest_cache();
    let mut bodies: Vec<String> = Vec::new();
    let (_, decision, _) = decide(&h, "").await;
    bodies.push(decision.to_string());
    let (status, answer, code) = h.start(VIEWER, &start_request("no-token")).await;
    assert_eq!(status, StatusCode::OK, "{code:?} {answer}");
    bodies.push(answer.to_string());
    let base = format!("/api/v1/hls/{}", session_of(&answer));
    for path in ["master.m3u8", "index.m3u8"] {
        let (_, headers, body, _) = h
            .call(Method::GET, &format!("{base}/{path}"), VIEWER, &[], None)
            .await;
        bodies.push(format!("{headers:?}"));
        bodies.push(String::from_utf8_lossy(&body).into_owned());
    }
    assert_eq!(h.release(&base).await, StatusCode::NO_CONTENT);
    h.settled().await;
    tracing::callsite::rebuild_interest_cache();
    // The failure paths log the most.
    h.pms
        .refused
        .lock()
        .expect("refused")
        .insert(SERVER_TOKEN.into(), StatusCode::UNAUTHORIZED);
    let (_, refused, _) = decide(&h, "").await;
    bodies.push(refused.to_string());
    let (_, refused, _) = h.start(VIEWER, &start_request("no-token-dead")).await;
    bodies.push(refused.to_string());
    let (_, refused, _) = browse(&h).await;
    bodies.push(refused.to_string());
    let accounts = h.state().sharing.plex_sessions.by_account();
    let metrics = crate::plex_source::metrics::prometheus(&accounts);
    bodies.push(metrics);
    let logs = String::from_utf8(logs.0.lock().expect("logs").clone()).expect("utf-8");
    assert!(
        logs.contains("Plex catalogue read failed"),
        "the capture saw the flows"
    );
    // The import's token, and the viewer's own plex.tv link token.
    for token in [SERVER_TOKEN, "account-token"] {
        assert!(!logs.contains(token), "a log line carries a Plex token");
        for body in &bodies {
            assert!(!body.contains(token), "a response carries a Plex token");
        }
    }
}
