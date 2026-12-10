//! T4d: Plex's own watched state under the viewer's own account, end to
//! end against the fake Plex Media Server and plex.tv (T4 design §4.2 and
//! §4.3, review amendment 10). The fake keeps each account's view count as
//! the T6 captures show Plex does (F20-F24): a timeline at 90 % or more
//! counts once per Plex session, a scrobble counts one more, an unscrobble
//! clears it. Every test asserts the count Plex ends with (T6 consult A).

use std::time::Instant;

use super::super::super::super::metrics::{marks, MarkOutcome, MarkTrigger};
use super::super::super::super::scrobble::Mark;
use super::*;

const SCROBBLE: &str = "/:/scrobble";
const UNSCROBBLE: &str = "/:/unscrobble";

/// One progress beat on `session` through the public route.
async fn beat(h: &Harness, session: Uuid, sequence: i64, position_ms: i64, watched: bool) {
    let body = json!({"session_id": session, "sequence": sequence,
                      "position_ms": position_ms, "duration_ms": 90_015, "watched": watched});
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

/// The watched route for movie 1.
async fn mark_watched(h: &Harness, watched: bool) -> Value {
    let (status, _, bytes, code) = h
        .call(
            Method::POST,
            &format!("/api/v1/shared/imports/{}/items/1/watched", h.import),
            VIEWER,
            &[(header::CONTENT_TYPE.as_str(), "application/json")],
            Some(&json!({ "watched": watched })),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{code:?} {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).expect("watched answer")
}

/// The item's detail through the public route, and how long it took.
async fn detail(h: &Harness) -> (Value, Duration) {
    let started = Instant::now();
    let (status, _, bytes, code) = h
        .call(
            Method::GET,
            &format!("/api/v1/shared/imports/{}/items/1", h.import),
            VIEWER,
            &[],
            None,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{code:?} {}",
        String::from_utf8_lossy(&bytes)
    );
    (
        serde_json::from_slice(&bytes).expect("detail"),
        started.elapsed(),
    )
}

/// Wait until the watched route's background marks are done.
async fn marks_done(h: &Harness) {
    let deadline = Instant::now() + END_BOUND;
    while !h.state().sharing.plex_marks.idle() {
        assert!(Instant::now() < deadline, "Plex marks never finished");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Where in everything Plex was asked the first request under `prefix`
/// that contains `with` is.
fn position(h: &Harness, prefix: &str, with: &str) -> Option<usize> {
    h.pms
        .asked("")
        .iter()
        .position(|uri| uri.starts_with(prefix) && uri.contains(with))
}

/// Where a session is past Plex's own 90 % of the fake's 361 s title.
const PAST_PLEX_THRESHOLD: i64 = 350_000;

/// End a playing session through its DELETE and wait for it to settle.
async fn release(h: &Harness, session: Uuid, held: &PlexSession) {
    assert_eq!(
        h.release(&format!("/api/v1/hls/{session}")).await,
        StatusCode::NO_CONTENT
    );
    ended(h, held).await;
}

/// Amendment 10: a viewer's own playback whose last applied beat was
/// watched scrobbles once, at End, after the stop and the stopped timeline;
/// one whose last beat was not watched sends nothing, and nothing is ever
/// unscrobbled from playback.
#[tokio::test]
async fn an_own_playback_scrobbles_at_end_only_when_its_last_beat_was_watched() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    let (session, held) = play(&h, "tv-scrobble").await;
    assert_eq!(held.account.source, TokenSource::Viewer);
    beat(&h, session, 1, 30_000, false).await;
    // Cinema's threshold below Plex's own: Plex does not count it.
    beat(&h, session, 2, 85_000, true).await;
    // Watched on the beat itself sends nothing yet.
    assert!(h.pms.asked(SCROBBLE).is_empty());
    release(&h, session, &held).await;
    assert_eq!(h.pms.view_count(VIEWER_TOKEN), 1, "counted once");
    let incarnation = held.incarnation.to_string();
    assert_eq!(
        h.pms.asked(SCROBBLE),
        ["/:/scrobble?key=1&identifier=com.plexapp.plugins.library"]
    );
    assert_eq!(h.pms.tokens(SCROBBLE), [VIEWER_TOKEN]);
    let stop = position(&h, STOP, &incarnation).expect("stopped");
    let stopped = position(&h, "/:/timeline", "state=stopped").expect("stopped timeline");
    let scrobble = position(&h, SCROBBLE, "").expect("scrobbled");
    assert!(
        stop < stopped && stopped < scrobble,
        "{:?}",
        h.pms.asked("")
    );

    // Watched, then not: the last applied beat decides, and nothing is sent.
    let (session, held) = play(&h, "tv-scrobble-back").await;
    beat(&h, session, 3, 85_000, true).await;
    beat(&h, session, 4, 20_000, false).await;
    release(&h, session, &held).await;
    assert_eq!(h.pms.asked(SCROBBLE).len(), 1);
    assert!(h.pms.asked(UNSCROBBLE).is_empty());
    assert_eq!(h.pms.view_count(VIEWER_TOKEN), 1);
}

/// Regression for the double count (T6 F23): a playback whose timeline
/// passed Plex's own 90 % was counted by Plex itself, so its End reads the
/// count risen since the Start and sends nothing: one view, not two.
#[tokio::test]
async fn an_end_after_plex_counted_the_view_itself_does_not_count_it_twice() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    let already = marks(MarkTrigger::Playback, Mark::Scrobble, MarkOutcome::Already);
    let (session, held) = play(&h, "tv-scrobble-auto").await;
    beat(&h, session, 1, PAST_PLEX_THRESHOLD, true).await;
    release(&h, session, &held).await;
    assert!(h.pms.asked(SCROBBLE).is_empty(), "{:?}", h.pms.asked(""));
    assert_eq!(h.pms.view_count(VIEWER_TOKEN), 1, "Plex's own count only");
    assert!(marks(MarkTrigger::Playback, Mark::Scrobble, MarkOutcome::Already) > already);
    // The End read the viewer's own count after its stopped timeline.
    let stopped = position(&h, "/:/timeline", "state=stopped").expect("stopped timeline");
    let read = h
        .pms
        .asked("")
        .iter()
        .rposition(|uri| uri.starts_with("/library/metadata/1?"))
        .expect("read at End");
    assert!(stopped < read, "{:?}", h.pms.asked(""));
}

/// Plex counted the view at 97 %, then the viewer sought back and stopped
/// earlier: the End still sends nothing, and the count stays 1.
#[tokio::test]
async fn a_seek_back_after_plexs_own_count_sends_nothing() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    let (session, held) = play(&h, "tv-scrobble-seek-back").await;
    beat(&h, session, 1, PAST_PLEX_THRESHOLD, true).await;
    held.report_at(Instant::now()).await.expect("timeline");
    assert_eq!(h.pms.view_count(VIEWER_TOKEN), 1, "Plex counted it");
    beat(&h, session, 2, 100_000, true).await;
    release(&h, session, &held).await;
    assert!(h.pms.asked(SCROBBLE).is_empty(), "{:?}", h.pms.asked(""));
    assert_eq!(h.pms.view_count(VIEWER_TOKEN), 1);
}

/// A rewatch below Plex's threshold of an item the viewer already watched
/// once: the count at End is still the Start's, so End scrobbles, 1 -> 2.
#[tokio::test]
async fn a_rewatch_below_plexs_threshold_counts_a_second_view() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    h.pms.change_view(VIEWER_TOKEN, "1", |view| view.count = 1);
    let (session, held) = play(&h, "tv-scrobble-rewatch").await;
    beat(&h, session, 1, 85_000, true).await;
    release(&h, session, &held).await;
    assert_eq!(h.pms.tokens(SCROBBLE), [VIEWER_TOKEN]);
    assert_eq!(h.pms.view_count(VIEWER_TOKEN), 2);
}

/// The End's read of the viewer's own count fails: nothing is sent, the
/// failure is counted, and the End settled as it would have.
#[tokio::test]
async fn a_failed_view_count_read_at_end_sends_nothing() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    let failed = marks(MarkTrigger::Playback, Mark::Scrobble, MarkOutcome::Failed);
    let (session, held) = play(&h, "tv-scrobble-read-failed").await;
    beat(&h, session, 1, 85_000, true).await;
    h.pms.refused_at.lock().expect("refused at").push((
        "/library/metadata/1",
        VIEWER_TOKEN.into(),
        StatusCode::INTERNAL_SERVER_ERROR,
    ));
    release(&h, session, &held).await;
    assert!(h.pms.asked(SCROBBLE).is_empty(), "{:?}", h.pms.asked(""));
    assert_eq!(h.pms.view_count(VIEWER_TOKEN), 0);
    assert!(marks(MarkTrigger::Playback, Mark::Scrobble, MarkOutcome::Failed) > failed);
}

/// Under the administrator's account nothing is scrobbled: Plex's own
/// timelines are all it hears (F8).
#[tokio::test]
async fn an_admin_playback_never_scrobbles() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    a.tv.set(Mode::NotListed);
    let (session, held) = play(&h, "tv-admin-watched").await;
    assert_eq!(held.account.source, TokenSource::Admin);
    beat(&h, session, 1, 85_000, true).await;
    release(&h, session, &held).await;
    assert!(h.pms.asked(SCROBBLE).is_empty() && h.pms.asked(UNSCROBBLE).is_empty());
}

/// A Plex 500 on the scrobble is logged and counted; the End settled as
/// it would have.
#[tokio::test]
async fn a_failed_scrobble_does_not_change_the_end() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    h.pms.refused_at.lock().expect("refused at").push((
        SCROBBLE,
        VIEWER_TOKEN.into(),
        StatusCode::INTERNAL_SERVER_ERROR,
    ));
    let failed = marks(MarkTrigger::Playback, Mark::Scrobble, MarkOutcome::Failed);
    let (session, held) = play(&h, "tv-scrobble-500").await;
    beat(&h, session, 1, 85_000, true).await;
    release(&h, session, &held).await;
    assert_eq!(h.pms.asked(SCROBBLE).len(), 1);
    assert!(marks(MarkTrigger::Playback, Mark::Scrobble, MarkOutcome::Failed) > failed);
    let route = crate::media_sessions::read_media_session_route(
        &*h.state().store,
        crate::media_sessions::RouteReadSite::Verdict,
        &session.to_string(),
    )
    .await
    .expect("route read")
    .expect("route");
    assert_eq!(route.terminal_reason.as_deref(), Some("deleted"));
}

/// Review M1: a playback scrobbles once, at its last End. The commit hands
/// the predecessor's watched state to the successor, so the predecessor
/// ends at the commit without a scrobble, and the successor scrobbles
/// after its own stopped timeline even with no beat of its own. The
/// importer plays as their own account (Importer).
#[tokio::test]
async fn a_playback_and_its_successors_scrobble_once() {
    use super::super::successors::{ack, ask_until_settled, control, exchange, offered, playing};
    let h = harness().await;
    let (answer, predecessor) = playing(&h, "tv-scrobble-switch").await;
    let first = h
        .state()
        .sharing
        .plex_sessions
        .get(predecessor)
        .expect("registered");
    assert_eq!(first.account.source, TokenSource::Importer);
    beat(&h, predecessor, 1, 85_000, true).await;
    let (status, _) = control(&h, predecessor, &exchange(&answer, 2, 480, true, None)).await;
    assert_eq!(status, StatusCode::OK);
    let (offer, sequence) = ask_until_settled(&h, &answer, predecessor, 3, 480).await;
    let (action_id, successor) = offered(&offer);
    let next = h
        .state()
        .sharing
        .plex_sessions
        .get(successor)
        .expect("successor");
    let commit = exchange(
        &answer,
        sequence + 1,
        480,
        true,
        Some(ack(&action_id, "committed")),
    );
    let (status, body) = control(&h, predecessor, &commit).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    // The predecessor ends at the commit: no scrobble there.
    assert!(first.settled_within(END_BOUND).await);
    assert!(
        h.pms.asked(SCROBBLE).is_empty(),
        "nothing at the commit: {:?}",
        h.pms.asked("")
    );
    // The successor, with no beat of its own, scrobbles at its End.
    release(&h, successor, &next).await;
    assert_eq!(h.pms.tokens(SCROBBLE), [SERVER_TOKEN], "once per playback");
    assert_eq!(h.pms.view_count(SERVER_TOKEN), 1);
    let asked = h.pms.asked("");
    let stopped = asked
        .iter()
        .rposition(|uri| uri.starts_with("/:/timeline") && uri.contains("state=stopped"))
        .expect("the successor's stopped timeline");
    let scrobble = position(&h, SCROBBLE, "").expect("scrobbled");
    assert!(stopped < scrobble, "{asked:?}");
}

/// T6 review 1: the Importer's baseline comes from the Start's part read and
/// the commit carries it to the successor. A rewatch of a title Plex counted
/// once, ended on the successor below Plex's own threshold, counts a second
/// view; a successor without the predecessor's baseline would see count 1
/// with no baseline and send nothing.
#[tokio::test]
async fn an_importer_rewatch_through_a_successor_counts_a_second_view() {
    use super::super::successors::{ack, ask_until_settled, control, exchange, offered, playing};
    let h = harness().await;
    h.pms.change_view(SERVER_TOKEN, "1", |v| v.count = 1);
    let (answer, predecessor) = playing(&h, "tv-scrobble-rewatch-switch").await;
    beat(&h, predecessor, 1, 85_000, true).await;
    let (status, _) = control(&h, predecessor, &exchange(&answer, 2, 480, true, None)).await;
    assert_eq!(status, StatusCode::OK);
    let (offer, sequence) = ask_until_settled(&h, &answer, predecessor, 3, 480).await;
    let (action_id, successor) = offered(&offer);
    let next = h
        .state()
        .sharing
        .plex_sessions
        .get(successor)
        .expect("successor");
    let commit = exchange(
        &answer,
        sequence + 1,
        480,
        true,
        Some(ack(&action_id, "committed")),
    );
    let (status, body) = control(&h, predecessor, &commit).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    release(&h, successor, &next).await;
    assert_eq!(
        h.pms.tokens(SCROBBLE),
        [SERVER_TOKEN],
        "{:?}",
        h.pms.asked("")
    );
    assert_eq!(h.pms.view_count(SERVER_TOKEN), 2);
}

/// Review S4: the watched route cleared Cinema's watch while the session
/// played; its End then scrobbles nothing, whatever its last beat said.
#[tokio::test]
async fn an_end_scrobbles_only_while_cinema_still_says_watched() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    let (session, held) = play(&h, "tv-scrobble-cleared").await;
    beat(&h, session, 1, 85_000, true).await;
    mark_watched(&h, false).await;
    marks_done(&h).await;
    release(&h, session, &held).await;
    assert!(h.pms.asked(SCROBBLE).is_empty(), "{:?}", h.pms.asked(""));
    assert_eq!(h.pms.view_count(VIEWER_TOKEN), 0);
}

/// An idle expiry is not the viewer's End: nothing is scrobbled.
#[tokio::test]
async fn an_expired_session_does_not_scrobble() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    let (session, held) = play(&h, "tv-scrobble-expired").await;
    beat(&h, session, 1, 85_000, true).await;
    held.request_end("expired");
    ended(&h, &held).await;
    assert!(h.pms.asked(SCROBBLE).is_empty(), "{:?}", h.pms.asked(""));
    assert_eq!(h.pms.view_count(VIEWER_TOKEN), 0);
}

/// The watched route tells Plex under the viewer's own account, after
/// reading that account's own count: scrobble, then unscrobble, each once,
/// never changing the answer.
#[tokio::test]
async fn the_watched_route_marks_the_viewers_own_account() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    let answer = mark_watched(&h, true).await;
    assert_eq!(answer["watch"]["watched"], json!(true));
    marks_done(&h).await;
    assert_eq!(
        h.pms.asked(SCROBBLE),
        ["/:/scrobble?key=1&identifier=com.plexapp.plugins.library"]
    );
    assert_eq!(h.pms.tokens(SCROBBLE), [VIEWER_TOKEN]);
    assert_eq!(h.pms.view_count(VIEWER_TOKEN), 1);
    let read = position(&h, "/library/metadata/1?", "").expect("read first");
    assert!(read < position(&h, SCROBBLE, "").expect("scrobbled"));
    mark_watched(&h, false).await;
    marks_done(&h).await;
    assert_eq!(h.pms.tokens(UNSCROBBLE), [VIEWER_TOKEN]);
    assert_eq!(h.pms.asked(SCROBBLE).len(), 1);
    assert_eq!(h.pms.view_count(VIEWER_TOKEN), 0);
}

/// A stopping node sends no watched mark: the route still answers from
/// Cinema, the background sync ends at its first pass on shutdown without
/// asking Plex, and the key is freed rather than left pending.
#[tokio::test]
async fn a_watched_mark_is_not_sent_once_the_node_is_shutting_down() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    let skipped = marks(MarkTrigger::Watched, Mark::Scrobble, MarkOutcome::Skipped);
    h.state().shutdown.cancel();
    let answer = mark_watched(&h, true).await;
    assert_eq!(answer["watch"]["watched"], json!(true));
    marks_done(&h).await;
    assert!(h.pms.asked(SCROBBLE).is_empty(), "{:?}", h.pms.asked(""));
    assert_eq!(h.pms.view_count(VIEWER_TOKEN), 0);
    assert!(marks(MarkTrigger::Watched, Mark::Scrobble, MarkOutcome::Skipped) > skipped);
}

/// Watched in Cinema, already counted in Plex (the viewer watched it
/// there): nothing is sent, and the count stays.
#[tokio::test]
async fn the_watched_route_sends_nothing_plex_already_says() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    h.pms.change_view(VIEWER_TOKEN, "1", |view| view.count = 2);
    let already = marks(MarkTrigger::Watched, Mark::Scrobble, MarkOutcome::Already);
    mark_watched(&h, true).await;
    marks_done(&h).await;
    assert!(h.pms.asked(SCROBBLE).is_empty(), "{:?}", h.pms.asked(""));
    assert_eq!(h.pms.view_count(VIEWER_TOKEN), 2);
    assert!(marks(MarkTrigger::Watched, Mark::Scrobble, MarkOutcome::Already) > already);
}

/// Unwatched in Cinema while Plex holds only a resume point (count 0):
/// nothing is sent, so Plex keeps that account's position (owner decision,
/// T6 consult A).
#[tokio::test]
async fn unwatching_keeps_the_viewers_own_plex_resume_point() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    h.pms
        .viewed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    mark_watched(&h, false).await;
    marks_done(&h).await;
    assert!(h.pms.asked(UNSCROBBLE).is_empty(), "{:?}", h.pms.asked(""));
    assert_eq!(
        h.pms.view(VIEWER_TOKEN, "1"),
        View {
            count: 0,
            offset: Some(108_006),
            last_viewed_at: Some(1_796_733_414),
        }
    );
}

/// Under the administrator's account the watched route sends nothing.
#[tokio::test]
async fn the_watched_route_sends_nothing_under_the_admin() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    a.tv.set(Mode::NotListed);
    mark_watched(&h, true).await;
    mark_watched(&h, false).await;
    marks_done(&h).await;
    assert!(h.pms.asked(SCROBBLE).is_empty() && h.pms.asked(UNSCROBBLE).is_empty());
}

/// Watched then unwatched at once: one task, which reads Cinema where it
/// ended (unwatched) and Plex's count (0): nothing to send at all.
#[tokio::test]
async fn a_quick_toggle_converges_to_cinemas_final_state() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    mark_watched(&h, true).await;
    mark_watched(&h, false).await;
    marks_done(&h).await;
    assert!(
        h.pms.asked(SCROBBLE).is_empty() && h.pms.asked(UNSCROBBLE).is_empty(),
        "{:?}",
        h.pms.asked("")
    );
    assert_eq!(h.pms.view_count(VIEWER_TOKEN), 0);
}

/// A Plex 500 on the mark is the server's, never the viewer's answer.
#[tokio::test]
async fn a_failed_watched_mark_does_not_change_the_answer() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    h.pms.refused_at.lock().expect("refused at").push((
        SCROBBLE,
        VIEWER_TOKEN.into(),
        StatusCode::INTERNAL_SERVER_ERROR,
    ));
    let failed = marks(MarkTrigger::Watched, Mark::Scrobble, MarkOutcome::Failed);
    let answer = mark_watched(&h, true).await;
    assert_eq!(
        (
            answer["updated"].clone(),
            answer["watch"]["watched"].clone()
        ),
        (json!(1), json!(true))
    );
    marks_done(&h).await;
    assert_eq!(h.pms.asked(SCROBBLE).len(), 1);
    assert!(marks(MarkTrigger::Watched, Mark::Scrobble, MarkOutcome::Failed) > failed);
    assert_eq!(h.pms.view_count(VIEWER_TOKEN), 0);
}

/// With no Cinema history, the detail carries where the viewer's own Plex
/// account left off: unwatched, sequence 0, `lastViewedAt` in ms. Nothing
/// is written; once Cinema holds history, it wins.
#[tokio::test]
async fn resume_falls_back_to_the_viewers_own_plex_position() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    h.pms
        .viewed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let server = client_identifier(&h).await;
    let charged = h.state().sharing.plex.viewer_reads_admitted(&server);
    let (detail_answer, _) = detail(&h).await;
    assert_eq!(
        detail_answer["watch"],
        json!({"position_ms": 108_006, "duration_ms": 90_015, "watched": false,
               "sequence": 0, "updated_at_ms": 1_796_733_414_000_i64})
    );
    assert_eq!(
        h.state().sharing.plex.viewer_reads_admitted(&server),
        charged + 1,
        "charged to the server's viewer budget"
    );
    assert!(h
        .pms
        .tokens("/library/metadata/1")
        .iter()
        .any(|t| t == VIEWER_TOKEN));
    // Nothing was written.
    let library = SourceId::parse("1").expect("id");
    let item = SourceId::parse("1").expect("id");
    assert_eq!(
        h.state()
            .store
            .remote_watch(h.import, library, item, h.viewer)
            .await
            .expect("watch"),
        None
    );
    // Cinema's own history wins.
    mark_watched(&h, true).await;
    marks_done(&h).await;
    let (detail_answer, _) = detail(&h).await;
    assert_eq!(detail_answer["watch"]["watched"], json!(true));
    assert!(detail_answer["watch"]["sequence"].as_i64() > Some(0));
}

/// Review S7: the importer's own account (Importer) resumes from its own
/// Plex position, read with the import's token, never a viewer's, and
/// charged once to the server's viewer budget.
#[tokio::test]
async fn resume_under_the_importer_reads_the_imports_own_account() {
    let h = harness().await;
    h.pms
        .viewed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let server = client_identifier(&h).await;
    let charged = h.state().sharing.plex.viewer_reads_admitted(&server);
    let (detail_answer, _) = detail(&h).await;
    assert_eq!(detail_answer["watch"]["position_ms"], json!(108_006));
    assert_eq!(detail_answer["watch"]["sequence"], json!(0));
    assert_eq!(detail_answer["watch"]["watched"], json!(false));
    assert_eq!(
        h.state().sharing.plex.viewer_reads_admitted(&server),
        charged + 1
    );
    let tokens = h.pms.tokens("/library/metadata/1");
    assert!(tokens.iter().any(|t| t == SERVER_TOKEN));
    assert!(!tokens.iter().any(|t| t == VIEWER_TOKEN), "{tokens:?}");
}

/// Review S7, D1 on a shared server: the importer resumes and marks with
/// the import's own token (their own share), a linked viewer with theirs,
/// and a viewer with no link is asked to link: nothing is read back or
/// sent for them, with any token.
#[tokio::test]
async fn on_a_shared_server_resume_and_marks_use_each_accounts_own_token() {
    let h = harness().await;
    shared(&h);
    h.pms
        .viewed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (detail_answer, _) = detail(&h).await;
    assert_eq!(detail_answer["watch"]["position_ms"], json!(108_006));
    mark_watched(&h, true).await;
    marks_done(&h).await;
    assert_eq!(h.pms.tokens(SCROBBLE), [SERVER_TOKEN]);

    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    shared(&h);
    h.pms
        .viewed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let before = h.pms.tokens("/library/metadata/1?").len();
    let (detail_answer, _) = detail(&h).await;
    assert_eq!(detail_answer["watch"]["position_ms"], json!(108_006));
    // Every read of the item carried the viewer's own token (the import's
    // answers only the receiver's bare scope proof, as in T4c).
    let read = h.pms.tokens("/library/metadata/1?")[before..].to_vec();
    assert!(
        !read.is_empty() && read.iter().all(|t| t == VIEWER_TOKEN),
        "{read:?}"
    );
    mark_watched(&h, true).await;
    marks_done(&h).await;
    assert_eq!(h.pms.tokens(SCROBBLE), [VIEWER_TOKEN]);

    h.state()
        .store
        .delete_plex_account(h.viewer)
        .await
        .expect("unlink");
    h.state().plex_accounts.evict(h.viewer);
    let read = h.pms.tokens.lock().expect("tokens").len();
    for (method, path, body) in [
        (
            Method::GET,
            format!("/api/v1/shared/imports/{}/items/1", h.import),
            None,
        ),
        (
            Method::POST,
            format!("/api/v1/shared/imports/{}/items/1/watched", h.import),
            Some(json!({ "watched": false })),
        ),
    ] {
        let (status, _, _, code) = h
            .call(
                method,
                &path,
                VIEWER,
                &[(header::CONTENT_TYPE.as_str(), "application/json")],
                body.as_ref(),
            )
            .await;
        assert_eq!(
            (status, code),
            (
                StatusCode::CONFLICT,
                Some("sharing_plex_viewer_link_required")
            ),
            "{path}"
        );
    }
    marks_done(&h).await;
    let catalogue: Vec<String> = h.pms.tokens.lock().expect("tokens")[read..]
        .iter()
        .map(|(path, _)| path.clone())
        .filter(|path| path.split('?').next() != Some("/library/sections"))
        .collect();
    assert!(catalogue.is_empty(), "{catalogue:?}");
}

/// Under the administrator's account nothing is read back: Cinema's
/// history alone decides resume, even though the import's own account has
/// a position.
#[tokio::test]
async fn resume_never_reads_the_administrators_account() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    a.tv.set(Mode::NotListed);
    h.pms
        .viewed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let server = client_identifier(&h).await;
    let charged = h.state().sharing.plex.viewer_reads_admitted(&server);
    let (detail_answer, _) = detail(&h).await;
    assert_eq!(detail_answer["watch"], Value::Null);
    assert_eq!(
        h.state().sharing.plex.viewer_reads_admitted(&server),
        charged
    );
}

/// The fallback is best effort: a spent budget, a slow server, an item the
/// share hides or a plex.tv refusal is simply no watch, a 200, and nothing
/// recorded on the link.
#[tokio::test]
async fn resume_failures_are_no_watch_and_never_a_refusal() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    h.pms
        .viewed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let server = client_identifier(&h).await;

    let viewer_reads = |h: &Harness| {
        h.pms
            .tokens("/library/metadata/1")
            .iter()
            .filter(|t| *t == VIEWER_TOKEN)
            .count()
    };
    {
        let _spent = SpentBudget::new(&h, server.clone());
        let before = viewer_reads(&h);
        let (detail_answer, took) = detail(&h).await;
        assert_eq!(detail_answer["watch"], Value::Null, "budget spent");
        assert_eq!(viewer_reads(&h), before, "nothing read past the budget");
        assert!(took < Duration::from_secs(5), "{took:?}");
    }

    h.pms
        .slow_items
        .lock()
        .expect("slow items")
        .push((VIEWER_TOKEN.into(), Duration::from_secs(20)));
    let (detail_answer, took) = detail(&h).await;
    assert_eq!(detail_answer["watch"], Value::Null, "timed out");
    assert!(took < Duration::from_secs(10), "{took:?}");
    h.pms.slow_items.lock().expect("slow items").clear();

    h.pms
        .hidden
        .lock()
        .expect("hidden")
        .push(VIEWER_TOKEN.into());
    let (detail_answer, _) = detail(&h).await;
    assert_eq!(detail_answer["watch"], Value::Null, "404");
    h.pms.hidden.lock().expect("hidden").clear();

    a.tv.set(Mode::Rejected);
    h.state().plex_accounts.evict(h.viewer);
    let (detail_answer, _) = detail(&h).await;
    assert_eq!(detail_answer["watch"], Value::Null, "plex.tv refused");
    let link = h
        .state()
        .store
        .get_plex_account(h.viewer)
        .await
        .expect("link")
        .expect("present");
    assert_eq!(link.last_error, None);

    // The refusal is kept for quiet asks (review S5), unrecorded.
    let asked = a.tv.asked();
    let (detail_answer, _) = detail(&h).await;
    assert_eq!(detail_answer["watch"], Value::Null);
    assert_eq!(a.tv.asked(), asked);

    // And with nothing wrong, the position comes back.
    a.tv.set(Mode::Listed);
    h.state().plex_accounts.evict(h.viewer);
    let (detail_answer, _) = detail(&h).await;
    assert_eq!(detail_answer["watch"]["position_ms"], json!(108_006));

    // Review S6: a plex.tv lookup that times out is no watch, and the
    // fallback does not ask again for a while: the next detail is quick
    // and plex.tv is not asked.
    *a.tv.delay.lock().expect("delay") = Duration::from_secs(30);
    h.state().plex_accounts.evict(h.viewer);
    let (detail_answer, took) = detail(&h).await;
    assert_eq!(detail_answer["watch"], Value::Null, "lookup timed out");
    assert!(took < Duration::from_secs(5), "{took:?}");
    let asked = a.tv.asked();
    let (detail_answer, took) = detail(&h).await;
    assert_eq!(detail_answer["watch"], Value::Null, "remembered");
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert_eq!(a.tv.asked(), asked, "plex.tv not asked again");
}
