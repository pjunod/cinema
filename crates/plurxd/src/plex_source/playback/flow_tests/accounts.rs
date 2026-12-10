//! T4b: the account a Plex title plays as, end to end against the fake
//! Plex Media Server and a fake plex.tv `resources` answer (T4 design §6,
//! review amendments 3-7).
//!
//! The harness's viewer is turned into an ordinary viewer of an owned
//! server an administrator imported; their own link (`account-token`, Plex
//! account `acct`) is what plex.tv lists, or not.

use std::sync::atomic::{AtomicUsize, Ordering};

use axum::routing::delete;
use plurx_core::domain::PlexAccountLink;
use plurx_core::sharing_plex_sessions::UnsettledPlexSession;

use super::super::super::account::TokenSource;
use super::super::super::reader::PlexReader;
use super::*;
use crate::plex_account::{PlexAccountManager, ServerAccess};

/// What the viewer's link answers at plex.tv `resources`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    /// The owned server, with the viewer's own token.
    #[default]
    Listed,
    /// Servers, but not this one.
    NotListed,
    /// plex.tv refuses the link (401).
    Rejected,
    /// plex.tv is down (500).
    Down,
}

/// A fake plex.tv: `resources` for the viewer's link, and sign-out, which
/// records the Plex stops already sent when it arrived.
#[derive(Clone)]
struct Tv {
    mode: Arc<Mutex<Mode>>,
    client_identifier: String,
    resources: Arc<AtomicUsize>,
    signouts: Arc<Mutex<Vec<Vec<String>>>>,
    /// The account token each sign-out carried.
    signout_tokens: Arc<Mutex<Vec<String>>>,
    pms: Pms,
    /// How long `resources` takes to answer.
    delay: Arc<Mutex<Duration>>,
}

impl Tv {
    fn set(&self, mode: Mode) {
        *self.mode.lock().expect("mode") = mode;
    }

    fn asked(&self) -> usize {
        self.resources.load(Ordering::SeqCst)
    }
}

async fn tv_serve(tv: Tv) -> String {
    let app = axum::Router::new()
        .route(
            "/api/v2/resources",
            get(|State(tv): State<Tv>, h: HeaderMap| async move {
                tv.resources.fetch_add(1, Ordering::SeqCst);
                let delay = *tv.delay.lock().expect("delay");
                tokio::time::sleep(delay).await;
                let own = h.get("x-plex-token").is_some_and(|v| v == "account-token");
                match *tv.mode.lock().expect("mode") {
                    Mode::Rejected => StatusCode::UNAUTHORIZED.into_response(),
                    Mode::Down => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                    Mode::NotListed => json_text("[]".into()),
                    Mode::Listed if !own => json_text("[]".into()),
                    Mode::Listed => json_text(
                        fixture("tv/resources-shared.json")
                            .replace(
                                "0123456789abcdef0123456789abcdef01234567",
                                &tv.client_identifier,
                            )
                            .replace("fixture-server-token-shared", VIEWER_TOKEN),
                    ),
                }
            }),
        )
        .route(
            "/api/v2/users/signout",
            delete(|State(tv): State<Tv>, h: HeaderMap| async move {
                let stops = tv.pms.asked(STOP);
                tv.signouts.lock().expect("signouts").push(stops);
                let token = h
                    .get("x-plex-token")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                tv.signout_tokens
                    .lock()
                    .expect("signout tokens")
                    .push(token);
                StatusCode::NO_CONTENT
            }),
        )
        .with_state(tv);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    format!("http://{addr}")
}

fn json_text(body: String) -> Response {
    ([("content-type", "application/json")], body).into_response()
}

fn link(state: &AppState, user_id: i64, account_uuid: &str, token: &str) -> PlexAccountLink {
    PlexAccountLink {
        user_id,
        account_uuid: account_uuid.into(),
        username: format!("plex-{user_id}"),
        token: state
            .sharing
            .key
            .seal_plex(
                plurx_core::secrets::PlexSecret::Account {
                    user_id,
                    account_uuid,
                },
                token,
            )
            .expect("seal"),
        linked_at_ms: 1,
        last_checked_at_ms: 1,
        last_error: None,
    }
}

/// The administrator who imported the server, and the fake plex.tv.
struct Accounts {
    tv: Tv,
    admin: i64,
}

/// An administrator imports the owned server instead of the harness's
/// viewer, whose own link is answered by a fake plex.tv.
async fn viewers(h: &mut Harness) -> Accounts {
    let state = h.receiver.state.clone();
    let admin = state
        .store
        .create_user("plex-import-admin", "fixture-hash", true)
        .await
        .expect("admin");
    state
        .store
        .put_plex_account(&link(&state, admin.id, "admin-acct", "admin-account-token"))
        .await
        .expect("admin link");
    writer(h)
        .execute(
            "UPDATE sharing_plex_imports SET linked_user_id=?1 WHERE import_id=?2",
            rusqlite::params![admin.id, h.import.to_string()],
        )
        .expect("imported by the administrator");
    let client_identifier = state
        .store
        .plex_import(h.import)
        .await
        .expect("record")
        .expect("present")
        .client_identifier;
    let tv = Tv {
        mode: Arc::default(),
        client_identifier,
        resources: Arc::default(),
        signouts: Arc::default(),
        signout_tokens: Arc::default(),
        pms: h.pms.clone(),
        delay: Arc::default(),
    };
    let base = tv_serve(tv.clone()).await;
    h.receiver.state.plex_accounts = Arc::new(
        PlexAccountManager::new(
            Arc::clone(&state.store),
            Arc::clone(&state.sharing.key),
            base,
        )
        // A slow plex.tv is answered, not timed out (see the authority
        // window test).
        .with_resources_timeout(END_BOUND),
    );
    Accounts {
        tv,
        admin: admin.id,
    }
}

async fn row(h: &Harness, incarnation: Uuid) -> UnsettledPlexSession {
    h.state()
        .store
        .unsettled_plex_sessions(16)
        .await
        .expect("rows")
        .into_iter()
        .find(|row| row.incarnation_id == incarnation)
        .expect("unsettled row")
}

/// A Start that plays: its bearer session and the live session.
async fn play(h: &Harness, player: &str) -> (Uuid, Arc<PlexSession>) {
    let (status, answer, code) = h.start(VIEWER, &start_request(player)).await;
    assert_eq!(status, StatusCode::OK, "{code:?} {answer}");
    let session = session_of(&answer);
    let held = h
        .state()
        .sharing
        .plex_sessions
        .get(session)
        .expect("registered");
    (session, held)
}

/// The session ended and its row settled (its end phase, not a poll).
async fn ended(h: &Harness, held: &PlexSession) {
    assert!(
        held.settled_within(END_BOUND).await,
        "session {} did not settle",
        held.session_id
    );
    assert!(h
        .state()
        .sharing
        .plex_sessions
        .get(held.session_id)
        .is_none());
    assert!(!h
        .state()
        .store
        .unsettled_plex_sessions(16)
        .await
        .expect("rows")
        .iter()
        .any(|row| row.incarnation_id == held.incarnation));
}

async fn fetch(h: &Harness, session: Uuid) -> StatusCode {
    h.call(
        Method::GET,
        &format!("/api/v1/hls/{session}/seg0.ts"),
        VIEWER,
        &[],
        None,
    )
    .await
    .0
}

#[tokio::test]
async fn a_listed_viewer_plays_under_their_own_token_and_d2_reads_the_owners() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    let request = start_request("tv-own");
    let (status, answer, code) = h.start(VIEWER, &request).await;
    assert_eq!(status, StatusCode::OK, "{code:?} {answer}");
    assert_eq!(a.tv.asked(), 1);
    let session = session_of(&answer);
    let held = h
        .state()
        .sharing
        .plex_sessions
        .get(session)
        .expect("registered");
    assert_eq!(held.account.source, TokenSource::Viewer);
    let recorded = row(&h, held.incarnation).await;
    assert_eq!(recorded.playing_account, format!("viewer:{}", h.viewer));
    assert_eq!(recorded.playing_user_id, Some(h.viewer));
    assert_eq!(recorded.playing_account_uuid.as_deref(), Some("acct"));
    // Plex's own share filters decide: the item is read with the viewer's
    // token too, and the transcode is entirely theirs.
    let item = h.pms.tokens("/library/metadata/1");
    assert!(item.iter().any(|t| t == SERVER_TOKEN) && item.iter().any(|t| t == VIEWER_TOKEN));
    for path in [DECISION, START, "/video/:/transcode/universal/session/"] {
        let tokens = h.pms.tokens(path);
        assert!(
            !tokens.is_empty() && tokens.iter().all(|t| t == VIEWER_TOKEN),
            "{path}"
        );
    }
    assert_eq!(fetch(&h, session).await, StatusCode::OK);
    assert_eq!(
        h.pms
            .tokens("/video/:/transcode/universal/session/")
            .last()
            .map(String::as_str),
        Some(VIEWER_TOKEN)
    );
    // D2 reads the owner's sessions with the owner's (the import's) token.
    let _ = held.classified_local().await;
    assert_eq!(h.pms.tokens("/status/sessions"), [SERVER_TOKEN]);

    // An exact retry replays the published answer and asks plex.tv nothing,
    // even with nothing cached.
    h.state().plex_accounts.evict(h.viewer);
    let (status, replay, _) = h.start(VIEWER, &request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay, answer);
    assert_eq!(a.tv.asked(), 1);

    assert_eq!(
        h.release(&format!("/api/v1/hls/{session}")).await,
        StatusCode::NO_CONTENT
    );
    h.settled().await;
    assert_eq!(h.pms.tokens(STOP), [VIEWER_TOKEN]);
}

#[tokio::test]
async fn a_viewer_plex_does_not_list_or_who_never_linked_plays_as_the_administrator() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    a.tv.set(Mode::NotListed);
    let (session, held) = play(&h, "tv-unlisted").await;
    assert_eq!(held.account.source, TokenSource::Admin);
    let recorded = row(&h, held.incarnation).await;
    assert_eq!(recorded.playing_account, format!("admin:{}", a.admin));
    assert_eq!(
        (recorded.playing_user_id, recorded.playing_account_uuid),
        (None, None)
    );
    assert!(h.pms.tokens(DECISION).iter().all(|t| t == SERVER_TOKEN));
    assert_eq!(
        h.release(&format!("/api/v1/hls/{session}")).await,
        StatusCode::NO_CONTENT
    );
    h.settled().await;

    // No link: plex.tv is not asked at all.
    h.state()
        .store
        .delete_plex_account(h.viewer)
        .await
        .expect("unlink");
    let asked = a.tv.asked();
    let (session, held) = play(&h, "tv-unlinked").await;
    assert_eq!(held.account.source, TokenSource::Admin);
    assert_eq!(a.tv.asked(), asked);
    assert_eq!(
        h.release(&format!("/api/v1/hls/{session}")).await,
        StatusCode::NO_CONTENT
    );
    h.settled().await;
}

#[tokio::test]
async fn plex_tv_refusals_are_typed_final_and_start_nothing() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    // plex.tv refuses the link: relink, recorded on the link (A-0D767D4F),
    // never the administrator's account.
    a.tv.set(Mode::Rejected);
    let (status, _, code) = super::decision::decide(&h, "").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, Some("sharing_plex_viewer_relink_required"));
    assert_eq!(
        h.state()
            .store
            .get_plex_account(h.viewer)
            .await
            .expect("link")
            .expect("kept")
            .last_error
            .as_deref(),
        Some("token_rejected")
    );
    let (status, _, code) = h.start(VIEWER, &start_request("tv-rejected")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, Some("sharing_plex_viewer_relink_required"));
    // plex.tv unreachable: its own unavailable code, no fallback.
    h.state().plex_accounts.evict(h.viewer);
    a.tv.set(Mode::Down);
    let (status, _, code) = super::decision::decide(&h, "").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(code, Some("sharing_plex_account_unavailable"));
    let (status, _, code) = h.start(VIEWER, &start_request("tv-down")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(code, Some("sharing_plex_account_unavailable"));
    assert!(h.pms.asked("/video/:/transcode/").is_empty());
    assert_eq!(h.unsettled().await, 0);
}

#[tokio::test]
async fn a_hidden_item_and_a_rejected_viewer_token_refuse_finally() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    // The viewer's share does not show the title: refused, never played
    // under the administrator's account.
    h.pms
        .hidden
        .lock()
        .expect("hidden")
        .push(VIEWER_TOKEN.into());
    let (status, _, code) = h.start(VIEWER, &start_request("tv-hidden")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, Some("sharing_plex_viewer_not_permitted"));
    let (status, _, code) = super::decision::decide(&h, "").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, Some("sharing_plex_viewer_not_permitted"));
    h.pms.hidden.lock().expect("hidden").clear();
    assert!(h.pms.asked("/video/:/transcode/").is_empty());

    // The server rejects the reused token: it is fetched once more, and
    // rejected again, fresh, it is final (not relink: plex.tv lists it).
    let asked = a.tv.asked();
    h.pms
        .refused
        .lock()
        .expect("refused")
        .insert(VIEWER_TOKEN.into(), StatusCode::UNAUTHORIZED);
    let (status, _, code) = h.start(VIEWER, &start_request("tv-token")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, Some("sharing_plex_viewer_token_rejected"));
    assert_eq!(a.tv.asked(), asked + 1, "one refetch");
    assert_eq!(
        h.state()
            .store
            .get_plex_account(h.viewer)
            .await
            .expect("link")
            .expect("kept")
            .last_error,
        None,
        "only plex.tv's own refusal marks the link"
    );
    assert!(h.pms.asked("/video/:/transcode/").is_empty());
    assert_eq!(h.unsettled().await, 0);
}

/// Choosing the account can wait on plex.tv longer than the store accepts
/// an authority observation (5 s): every fresh Start proves its authority
/// again, so a viewer plex.tv answers slowly about still starts, here under
/// the administrator's account.
#[tokio::test]
async fn a_slow_plex_tv_answer_still_starts_under_the_administrator() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    a.tv.set(Mode::NotListed);
    *a.tv.delay.lock().expect("delay") = Duration::from_millis(6_000);
    let (session, held) = play(&h, "tv-slow").await;
    assert_eq!(held.account.source, TokenSource::Admin);
    assert_eq!(a.tv.asked(), 1);
    assert_eq!(
        h.release(&format!("/api/v1/hls/{session}")).await,
        StatusCode::NO_CONTENT
    );
    h.settled().await;
}

/// The import's token plays only while the account that imported the
/// server is linked: without it, neither that account itself nor a viewer
/// who would play as the administrator starts. Permanent, so 409, not 503.
#[tokio::test]
async fn without_the_importers_link_nobody_starts_under_the_import() {
    // A bystander's link keeps the Plex switch on throughout.
    let bystander = |h: &Harness| {
        let state = h.state().clone();
        async move {
            let user = state
                .store
                .create_user("plex-bystander", "fixture-hash", false)
                .await
                .expect("bystander");
            state
                .store
                .put_plex_account(&link(&state, user.id, "bystander", "bystander-token"))
                .await
                .expect("bystander link");
        }
    };
    // The importing account itself, unlinked.
    let h = harness().await;
    bystander(&h).await;
    h.state()
        .store
        .delete_plex_account(h.viewer)
        .await
        .expect("importer unlinks");
    let (status, _, code) = super::decision::decide(&h, "").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, Some("sharing_plex_token_rejected"));
    let (status, _, code) = h.start(VIEWER, &start_request("importer-unlinked")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, Some("sharing_plex_token_rejected"));
    assert!(h.pms.asked("/video/:/transcode/").is_empty());
    assert_eq!(h.unsettled().await, 0);

    // A viewer who would play as the administrator, after the
    // administrator who imported the server unlinked.
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    a.tv.set(Mode::NotListed);
    h.state()
        .store
        .delete_plex_account(a.admin)
        .await
        .expect("administrator unlinks");
    let (status, _, code) = super::decision::decide(&h, "").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, Some("sharing_plex_token_rejected"));
    let (status, _, code) = h.start(VIEWER, &start_request("admin-unlinked")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, Some("sharing_plex_token_rejected"));
    assert!(h.pms.asked("/video/:/transcode/").is_empty());
    assert_eq!(h.unsettled().await, 0);
}

/// A 403 at the Start's own Plex decision under the viewer's account is
/// their share refusing the title, final like a hidden item; under the
/// administrator's account it stays the transient refusal it was.
#[tokio::test]
async fn a_start_plex_refuses_under_the_viewers_account_is_not_permitted() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    h.pms.refused_at.lock().expect("refused at").push((
        DECISION,
        VIEWER_TOKEN.into(),
        StatusCode::FORBIDDEN,
    ));
    let (status, _, code) = h.start(VIEWER, &start_request("tv-forbidden")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, Some("sharing_plex_viewer_not_permitted"));
    // The refused Start ended its session (stop sent, row settled).
    h.settled().await;
    assert_eq!(h.unsettled().await, 0);

    a.tv.set(Mode::NotListed);
    h.state().plex_accounts.evict(h.viewer);
    h.pms.refused_at.lock().expect("refused at").push((
        DECISION,
        SERVER_TOKEN.into(),
        StatusCode::FORBIDDEN,
    ));
    let (status, _, code) = h.start(VIEWER, &start_request("admin-forbidden")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{code:?}");
    // The refused Start ended its session (stop sent, row settled).
    h.settled().await;
    assert_eq!(h.unsettled().await, 0);
}

/// T4c: the import is of a server Plex shares with the administrator who
/// imported it (not one they own).
fn shared(h: &Harness) {
    writer(h)
        .execute(
            "UPDATE sharing_plex_imports SET owner_kind='shared' WHERE import_id=?1",
            rusqlite::params![h.import.to_string()],
        )
        .expect("shared server");
}

/// A viewer catalogue read through the public router.
async fn browse(h: &Harness, path: &str) -> (StatusCode, Value, Option<&'static str>) {
    let (status, _, bytes, code) = h
        .call(
            Method::GET,
            &format!("/api/v1/shared{path}"),
            VIEWER,
            &[],
            None,
        )
        .await;
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        code,
    )
}

fn items(h: &Harness, library: &str) -> String {
    format!("/imports/{}/libraries/{library}/items?limit=12", h.import)
}

/// Assign `library` of the import to `user` too.
async fn assign(h: &Harness, users: &[i64], libraries: &[&str]) {
    let state = h.state();
    let stored = state
        .store
        .sharing_import(h.import)
        .await
        .expect("import")
        .expect("present");
    let mut assignments = Vec::new();
    for user in users {
        for library in libraries {
            assignments.push(Assignment {
                library_id: SourceId::parse(library).expect("id"),
                user_id: *user,
            });
        }
    }
    assert!(matches!(
        state
            .store
            .assign_share_viewers(
                h.import,
                stored.summary.assignment_generation,
                assignments,
                clock_ms(),
            )
            .await
            .expect("assign"),
        MutationOutcome::Applied
    ));
}

/// D1 and T4c: a viewer of a shared server whose own Plex link lists it
/// browses and plays with their own server token; Plex's share decides.
#[tokio::test]
async fn a_listed_viewer_of_a_shared_server_browses_and_plays_with_their_own_token() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    shared(&h);
    let catalogue = h.pms.tokens.lock().expect("tokens").len();
    let (status, listed, code) = browse(&h, "/libraries").await;
    assert_eq!(status, StatusCode::OK, "{code:?} {listed}");
    let rows = listed["libraries"].as_array().expect("rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["availability"], json!("unverified"));
    let (status, page, code) = browse(&h, &items(&h, "1")).await;
    assert_eq!(status, StatusCode::OK, "{code:?} {page}");
    assert!(!page["items"].as_array().expect("items").is_empty());
    let (status, item, code) = browse(&h, &format!("/imports/{}/items/1", h.import)).await;
    assert_eq!(status, StatusCode::OK, "{code:?} {item}");
    // Every catalogue read for this viewer carried their own token: the
    // section list, the page and the item detail. The import's token only
    // answers the receiver's own scope proof that the import still holds
    // the libraries and items it answered (bare section list and metadata
    // membership reads, never shown to the viewer).
    let since: Vec<(String, String)> = h.pms.tokens.lock().expect("tokens")[catalogue..].to_vec();
    for read in ["/library/sections/1/all?", "/library/metadata/1?"] {
        let tokens: Vec<&String> = since
            .iter()
            .filter(|(path, _)| path.starts_with(read))
            .map(|(_, t)| t)
            .collect();
        assert!(
            !tokens.is_empty() && tokens.iter().all(|t| *t == VIEWER_TOKEN),
            "{read} {tokens:?}"
        );
    }
    for (path, token) in &since {
        assert!(
            token == VIEWER_TOKEN || !path.contains('?'),
            "{path} {token}"
        );
    }
    // A batch (continue watching, next episode) reads with it too.
    let before = h.pms.tokens("/library/metadata/1,2").len();
    let batch = plurx_core::sharing_catalogue::MetadataBatch {
        item_ids: vec![
            SourceId::parse("1").expect("id"),
            SourceId::parse("2").expect("id"),
        ],
    };
    let read = h
        .state()
        .sharing
        .read_catalogue(h.state(), h.import, h.viewer, CatalogueRead::Batch(batch))
        .await;
    assert!(matches!(read, Ok((_, CatalogueReply::Batch(_)))));
    assert_eq!(
        h.pms.tokens("/library/metadata/1,2")[before..],
        [VIEWER_TOKEN.to_owned()]
    );

    // And plays as themselves: decision, Start and transcode all theirs.
    let (status, _, code) = super::decision::decide(&h, "").await;
    assert_eq!(status, StatusCode::OK, "{code:?}");
    let (session, held) = play(&h, "tv-shared").await;
    assert_eq!(held.account.source, TokenSource::Viewer);
    for path in [DECISION, START] {
        let tokens = h.pms.tokens(path);
        assert!(
            !tokens.is_empty() && tokens.iter().all(|t| t == VIEWER_TOKEN),
            "{path}"
        );
    }
    assert!(a.tv.asked() >= 1);
    assert_eq!(
        h.release(&format!("/api/v1/hls/{session}")).await,
        StatusCode::NO_CONTENT
    );
    h.settled().await;
}

/// PF-21: a viewer's library list is their assignment intersected with the
/// sections their own token lists; the importer's list is unchanged and
/// read with the import's token.
#[tokio::test]
async fn a_shared_servers_libraries_are_what_the_viewers_own_share_lists() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    shared(&h);
    assign(&h, &[h.viewer, a.admin], &["1", "2"]).await;
    h.pms
        .unshared_sections
        .lock()
        .expect("unshared")
        .push("2".into());
    let (status, listed, code) = browse(&h, "/libraries").await;
    assert_eq!(status, StatusCode::OK, "{code:?} {listed}");
    let libraries: Vec<&str> = listed["libraries"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|r| r["library_id"].as_str().expect("library"))
        .collect();
    assert_eq!(libraries, ["1"]);
    // The viewer's section list is reused for 60 s: listing again asks
    // Plex nothing with their token.
    let viewer_sections = |h: &Harness| {
        h.pms
            .tokens("/library/sections")
            .iter()
            .filter(|t| *t == VIEWER_TOKEN)
            .count()
    };
    let sections = viewer_sections(&h);
    let (status, _, _) = browse(&h, "/libraries").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(viewer_sections(&h), sections);

    // The importer reads with the import's token and sees both, plex.tv
    // never asked for them.
    let asked = a.tv.asked();
    let read = h
        .state()
        .sharing
        .read_catalogue(h.state(), h.import, a.admin, CatalogueRead::Libraries)
        .await;
    let Ok((_, CatalogueReply::Libraries(libraries))) = read else {
        panic!("importer libraries");
    };
    assert_eq!(libraries.len(), 2);
    assert_eq!(
        h.pms.tokens("/library/sections").last().map(String::as_str),
        Some(SERVER_TOKEN)
    );
    assert_eq!(a.tv.asked(), asked);
}

/// A slow plex.tv does not hold a viewer's library list: it answers by its
/// deadline with the assignment (`unverified`, browsing answers why), and
/// the check finishes in the background, so the next list is the viewer's
/// own share, from the caches.
#[tokio::test]
async fn a_slow_plex_tv_lists_libraries_by_the_deadline_and_the_next_list_is_cached() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    shared(&h);
    assign(&h, &[h.viewer], &["1", "2"]).await;
    h.pms
        .unshared_sections
        .lock()
        .expect("unshared")
        .push("2".into());
    *a.tv.delay.lock().expect("delay") = Duration::from_millis(4_500);
    let libraries = |listed: &Value| -> Vec<String> {
        listed["libraries"]
            .as_array()
            .expect("rows")
            .iter()
            .map(|r| {
                assert_eq!(r["availability"], json!("unverified"));
                r["library_id"].as_str().expect("library").to_owned()
            })
            .collect()
    };
    let started = std::time::Instant::now();
    let (status, listed, code) = browse(&h, "/libraries").await;
    assert_eq!(status, StatusCode::OK, "{code:?} {listed}");
    assert!(
        started.elapsed() < Duration::from_millis(4_000),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(libraries(&listed), ["1", "2"]);
    // The check still running fills the caches.
    let filled = std::time::Instant::now() + Duration::from_secs(10);
    while h
        .pms
        .tokens("/library/sections")
        .iter()
        .all(|t| t != VIEWER_TOKEN)
    {
        assert!(std::time::Instant::now() < filled, "background check");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let asked = a.tv.asked();
    let started = std::time::Instant::now();
    let (status, listed, code) = browse(&h, "/libraries").await;
    assert_eq!(status, StatusCode::OK, "{code:?} {listed}");
    assert!(
        started.elapsed() < Duration::from_millis(1_000),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(libraries(&listed), ["1"]);
    assert_eq!(a.tv.asked(), asked, "plex.tv answered from the cache");
}

/// D1: a viewer of a shared server without a link it is shared with (none,
/// or plex.tv does not list the server for theirs) sees the
/// `account_link_required` marker and the link code, and nothing is read
/// for them with the importer's token.
#[tokio::test]
async fn an_unlinked_or_unlisted_viewer_of_a_shared_server_is_asked_to_link_and_sees_nothing() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    shared(&h);
    for unlinked in [false, true] {
        if unlinked {
            h.state()
                .store
                .delete_plex_account(h.viewer)
                .await
                .expect("unlink");
        } else {
            a.tv.set(Mode::NotListed);
        }
        h.state().plex_accounts.evict(h.viewer);
        let asked = a.tv.asked();
        let read = h.pms.tokens.lock().expect("tokens").len();
        let (status, listed, _) = browse(&h, "/libraries").await;
        assert_eq!(status, StatusCode::OK);
        let rows = listed["libraries"].as_array().expect("rows");
        assert_eq!(rows.len(), 1, "the assigned library stays listed");
        assert_eq!(
            rows[0]["availability"],
            json!(crate::http::shared_library::ACCOUNT_LINK_REQUIRED)
        );
        // The row protocol-cases.json `assigned_libraries` pins.
        let fixture = crate::sharing_protocol_fixture::fixture();
        let pinned = fixture["assigned_libraries"]["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .find(|r| r["id"] == "plex-account-link-required")
            .expect("row")["row"]
            .clone();
        let keys = |v: &Value| {
            let mut keys: Vec<String> = v.as_object().expect("row").keys().cloned().collect();
            keys.sort_unstable();
            keys
        };
        assert_eq!(keys(&rows[0]), keys(&pinned));
        for path in [
            format!("/imports/{}/libraries", h.import),
            items(&h, "1"),
            format!("/imports/{}/items/1", h.import),
        ] {
            let (status, body, code) = browse(&h, &path).await;
            assert_eq!(status, StatusCode::CONFLICT, "{path}");
            assert_eq!(code, Some("sharing_plex_viewer_link_required"), "{path}");
            assert_eq!(
                body["message"],
                json!(super::super::super::playback::VIEWER_LINK_REQUIRED)
            );
        }
        // Never the importer's view: nothing of the catalogue was read for
        // this viewer, with any token. At most the import's section list,
        // the receiver's own proof that the import holds its libraries.
        let catalogue: Vec<String> = h.pms.tokens.lock().expect("tokens")[read..]
            .iter()
            .map(|(path, _)| path.clone())
            .filter(|path| path.split('?').next() != Some("/library/sections"))
            .collect();
        assert!(catalogue.is_empty(), "{catalogue:?}");
        let (status, _, code) = super::decision::decide(&h, "").await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(code, Some("sharing_plex_viewer_link_required"));
        let (status, _, code) = h.start(VIEWER, &start_request("tv-unlisted")).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(code, Some("sharing_plex_viewer_link_required"));
        if unlinked {
            assert_eq!(a.tv.asked(), asked, "no link: plex.tv is not asked");
        }
    }
    assert!(h.pms.asked("/video/:/transcode/").is_empty());
    assert_eq!(h.unsettled().await, 0);
}

/// review-t5 decision 3: plex.tv rejecting the viewer's own link is a
/// "link again" on browse as on the decision and the Start, never the
/// source's access refusal; plex.tv down is its own unavailable code.
#[tokio::test]
async fn a_shared_server_viewer_whose_link_plex_tv_rejects_is_asked_to_link_again() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    shared(&h);
    a.tv.set(Mode::Rejected);
    for path in [format!("/imports/{}/libraries", h.import), items(&h, "1")] {
        let (status, _, code) = browse(&h, &path).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}");
        assert_eq!(code, Some("sharing_plex_viewer_relink_required"), "{path}");
    }
    let (status, _, code) = super::decision::decide(&h, "").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, Some("sharing_plex_viewer_relink_required"));
    let (status, _, code) = h.start(VIEWER, &start_request("tv-relink")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, Some("sharing_plex_viewer_relink_required"));
    h.state().plex_accounts.evict(h.viewer);
    a.tv.set(Mode::Down);
    let (status, _, code) = browse(&h, &items(&h, "1")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(code, Some("sharing_plex_account_unavailable"));
    assert!(h.pms.asked("/video/:/transcode/").is_empty());
}

/// Amendment 5: an item the viewer's own share hides (Plex answers 404 with
/// an HTML body) while the import's token sees it is refused finally,
/// never played under the importer's account; on browse it is absent.
#[tokio::test]
async fn an_item_a_shared_servers_viewer_cannot_see_is_not_visible_to_them() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    shared(&h);
    h.pms
        .hidden
        .lock()
        .expect("hidden")
        .push(VIEWER_TOKEN.into());
    let (status, _, code) = browse(&h, &format!("/imports/{}/items/1", h.import)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{code:?}");
    // A parent the share hides is absent the same way, never an outage:
    // the fake answers every `children` read 404, as Plex does then.
    h.pms.hidden.lock().expect("hidden").clear();
    let (status, _, code) = browse(
        &h,
        &format!("/imports/{}/items/1/children?limit=12", h.import),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{code:?}");
    assert_eq!(code, Some("sharing_not_found"));
    h.pms
        .hidden
        .lock()
        .expect("hidden")
        .push(VIEWER_TOKEN.into());
    let (status, _, code) = super::decision::decide(&h, "").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, Some("sharing_plex_viewer_not_permitted"));
    let (status, _, code) = h.start(VIEWER, &start_request("tv-hidden-shared")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, Some("sharing_plex_viewer_not_permitted"));
    assert!(h.pms.asked("/video/:/transcode/").is_empty());
    assert_eq!(h.unsettled().await, 0);
}

/// The server rejecting a viewer's reused token on browse: fetched once
/// more from plex.tv, and a fresh one rejected is final for them, never
/// reported as a dead import.
#[tokio::test]
async fn a_shared_server_rejecting_the_viewers_token_on_browse_is_theirs_not_the_imports() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    shared(&h);
    let (status, _, _) = browse(&h, &items(&h, "1")).await;
    assert_eq!(status, StatusCode::OK);
    let asked = a.tv.asked();
    h.pms
        .refused
        .lock()
        .expect("refused")
        .insert(VIEWER_TOKEN.into(), StatusCode::UNAUTHORIZED);
    let (status, _, code) = browse(&h, &items(&h, "1")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, Some("sharing_plex_viewer_token_rejected"));
    assert_eq!(a.tv.asked(), asked + 1, "one refetch");
    let record = h
        .state()
        .store
        .plex_import(h.import)
        .await
        .expect("record")
        .expect("present");
    assert!(
        !h.state()
            .sharing
            .plex
            .token_rejected(h.import, record.updated_at_ms),
        "the import's own token is not marked"
    );
}

/// Every art descriptor (kind, variant, url) a shared item answer carries.
fn art_urls(value: &Value) -> Vec<(String, String, String)> {
    let mut found = Vec::new();
    match value {
        Value::Object(map) => {
            if let (
                Some(Value::String(kind)),
                Some(Value::String(variant)),
                Some(Value::String(url)),
            ) = (map.get("kind"), map.get("variant"), map.get("url"))
            {
                if url.contains("/art/") {
                    found.push((kind.clone(), variant.clone(), url.clone()));
                }
            }
            for v in map.values() {
                found.extend(art_urls(v));
            }
        }
        Value::Array(values) => values.iter().for_each(|v| found.extend(art_urls(v))),
        _ => {}
    }
    found
}

/// The art URL of `kind` and `variant` the viewer's item answer issued.
async fn art_url(h: &Harness, kind: &str, variant: &str) -> String {
    let (status, item, code) = browse(h, &format!("/imports/{}/items/1", h.import)).await;
    assert_eq!(status, StatusCode::OK, "{code:?} {item}");
    art_urls(&item)
        .into_iter()
        .find(|(k, v, _)| k == kind && v == variant)
        .map(|(_, _, url)| url)
        .unwrap_or_else(|| panic!("{kind} {variant} in {item}"))
}

async fn get_art(h: &Harness, url: &str) -> (StatusCode, Option<&'static str>) {
    let (status, _, _, code) = h.call(Method::GET, url, VIEWER, &[], None).await;
    (status, code)
}

/// T4c: a shared server's images are read with the viewer's own token;
/// a viewer without a link it is shared with gets no image (never the
/// importer's), and their token the server rejects is evicted.
#[tokio::test]
async fn a_shared_servers_art_is_the_viewers_own_or_none() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    shared(&h);
    // The harness read the item with the importer's token while the server
    // was still owned; only reads after it became shared are the viewer's.
    let owned_reads = h.pms.tokens.lock().expect("tokens").len();
    let poster = art_url(&h, "poster", "w300").await;
    let backdrop = art_url(&h, "backdrop", "w780").await;
    let poster_large = art_url(&h, "poster", "w500").await;
    let (status, code) = get_art(&h, &poster).await;
    assert_eq!(status, StatusCode::OK, "{code:?}");
    let photos = h.pms.tokens("/photo/");
    assert!(
        !photos.is_empty() && photos.iter().all(|t| t == VIEWER_TOKEN),
        "{photos:?}"
    );
    let item_reads: Vec<(String, String)> = h.pms.tokens.lock().expect("tokens")[owned_reads..]
        .iter()
        .filter(|(path, _)| path.starts_with("/library/metadata/1?"))
        .cloned()
        .collect();
    assert!(
        !item_reads.is_empty() && item_reads.iter().all(|(_, token)| token == VIEWER_TOKEN),
        "{item_reads:?}"
    );

    // The server rejects the viewer's token: refused, and their account
    // and section lists are forgotten, so the next read asks plex.tv.
    h.pms.refused_at.lock().expect("refused at").push((
        "/photo/",
        VIEWER_TOKEN.into(),
        StatusCode::UNAUTHORIZED,
    ));
    let (status, code) = get_art(&h, &backdrop).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(code, Some("sharing_art_unavailable"));
    let asked = a.tv.asked();
    h.pms.refused_at.lock().expect("refused at").clear();
    let (status, _, _) = browse(&h, &items(&h, "1")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(a.tv.asked() > asked, "the rejected token was evicted");

    // Unlinked: refused, and nothing is read with the importer's token.
    h.state()
        .store
        .delete_plex_account(h.viewer)
        .await
        .expect("unlink");
    h.state().plex_accounts.evict(h.viewer);
    let photos = h.pms.tokens("/photo/").len();
    let (status, code) = get_art(&h, &poster_large).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(code, Some("sharing_art_unavailable"));
    assert_eq!(h.pms.tokens("/photo/").len(), photos);
}

/// Keeps `server`'s viewer budget spent until dropped, then refills it. It
/// is put an hour of reads in debt rather than drained by a spinning thread,
/// which a loaded machine could deschedule long enough for a read to slip
/// through.
struct SpentBudget {
    state: AppState,
    server: String,
}

impl SpentBudget {
    fn new(h: &Harness, server: String) -> Self {
        let debt = -f64::from(super::super::super::reader::VIEWER_READS_PER_SECOND) * 3600.0;
        h.state()
            .sharing
            .plex
            .set_viewer_budget(&server, Some(debt));
        Self {
            state: h.state().clone(),
            server,
        }
    }
}

impl Drop for SpentBudget {
    fn drop(&mut self) {
        self.state
            .sharing
            .plex
            .set_viewer_budget(&self.server, None);
    }
}

async fn client_identifier(h: &Harness) -> String {
    h.state()
        .store
        .plex_import(h.import)
        .await
        .expect("record")
        .expect("present")
        .client_identifier
}

/// The viewer budget is charged once per read (a page, an image), waited
/// on briefly, and refuses browsing busy only while it stays spent; a
/// decision or Start is never refused by it.
#[tokio::test]
async fn the_viewer_budget_waits_refuses_browsing_busy_and_never_a_start() {
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    shared(&h);
    let server = client_identifier(&h).await;
    let poster = art_url(&h, "poster", "w300").await;

    // Spent but refilling: the image waits for its token and is served.
    while h.state().sharing.plex.charge_viewer(&server) {}
    let started = std::time::Instant::now();
    let (status, code) = get_art(&h, &poster).await;
    assert_eq!(status, StatusCode::OK, "{code:?}");
    assert!(started.elapsed() >= Duration::from_millis(20));

    // One page is one charge, though it sends Plex more than one request.
    let viewer_requests = |h: &Harness| {
        h.pms
            .tokens
            .lock()
            .expect("tokens")
            .iter()
            .filter(|(_, t)| t == VIEWER_TOKEN)
            .count()
    };
    let requests = viewer_requests(&h);
    let admitted = h.state().sharing.plex.viewer_reads_admitted(&server);
    let (status, _, code) = browse(&h, &items(&h, "1")).await;
    assert_eq!(status, StatusCode::OK, "{code:?}");
    assert!(viewer_requests(&h) - requests >= 2);
    assert_eq!(
        h.state().sharing.plex.viewer_reads_admitted(&server) - admitted,
        1
    );

    // Kept spent: browsing answers busy, a Start still plays.
    let spent = SpentBudget::new(&h, server.clone());
    let (status, _, code) = browse(&h, &format!("/imports/{}/items/1", h.import)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code, Some("sharing_metadata_capacity"));
    let (status, _, code) = super::decision::decide(&h, "").await;
    assert_eq!(status, StatusCode::OK, "{code:?}");
    let (session, held) = play(&h, "tv-busy-posters").await;
    assert_eq!(held.account.source, TokenSource::Viewer);
    drop(spent);
    assert_eq!(
        h.release(&format!("/api/v1/hls/{session}")).await,
        StatusCode::NO_CONTENT
    );
    h.settled().await;
}

/// The importing account of a shared server reads and plays it with the
/// import's token exactly as before T4c: plex.tv is not asked.
#[tokio::test]
async fn the_importer_of_a_shared_server_reads_and_plays_as_before() {
    let h = harness().await;
    shared(&h);
    let (status, _, code) = browse(&h, &items(&h, "1")).await;
    assert_eq!(status, StatusCode::OK, "{code:?}");
    assert!(h
        .pms
        .tokens("/library/sections")
        .iter()
        .all(|t| t == SERVER_TOKEN));
    let (session, held) = play(&h, "importer-shared").await;
    assert_eq!(held.account.source, TokenSource::Importer);
    assert!(h.pms.tokens(DECISION).iter().all(|t| t == SERVER_TOKEN));
    assert_eq!(
        h.release(&format!("/api/v1/hls/{session}")).await,
        StatusCode::NO_CONTENT
    );
    h.settled().await;
}

/// The viewer's own session ends before this server signs out of their
/// account; their session under the administrator's account, and every
/// session of an unrelated user's unlink, plays on.
#[tokio::test]
async fn unlink_ends_own_sessions_before_sign_out_and_spares_the_rest() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    let (_, own) = play(&h, "tv-own").await;
    assert_eq!(own.account.source, TokenSource::Viewer);
    a.tv.set(Mode::NotListed);
    h.state().plex_accounts.evict(h.viewer);
    let (admin_session, admin) = play(&h, "tv-admin").await;
    assert_eq!(admin.account.source, TokenSource::Admin);

    // An unrelated user unlinks: nothing of the viewer's ends.
    let other = h
        .state()
        .store
        .create_user("plex-other", "fixture-hash", false)
        .await
        .expect("other");
    h.state()
        .store
        .create_token(
            &plurx_core::auth::hash_token("plex-other-login"),
            other.id,
            None,
        )
        .await
        .expect("login");
    h.state()
        .store
        .put_plex_account(&link(
            h.state(),
            other.id,
            "other-acct",
            "other-account-token",
        ))
        .await
        .expect("other link");
    let (status, _, _, _) = h
        .call_as(
            "plex-other-login",
            Method::DELETE,
            "/api/v1/plex/account",
            VIEWER,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(own.serving(clock_ms()) && admin.serving(clock_ms()));

    // The viewer unlinks: their own session is stopped (with their own
    // token) and settled before the sign-out.
    let (status, _, _, _) = h
        .call(Method::DELETE, "/api/v1/plex/account", VIEWER, &[], None)
        .await;
    assert_eq!(status, StatusCode::OK);
    ended(&h, &own).await;
    let signouts = a.tv.signouts.lock().expect("signouts").clone();
    assert_eq!(signouts.len(), 2);
    assert!(signouts[1]
        .iter()
        .any(|stop| stop.contains(&own.incarnation.to_string())));
    assert!(h.pms.tokens(STOP).iter().all(|t| t == VIEWER_TOKEN));
    // The administrator's account still plays for them.
    assert!(admin.serving(clock_ms()));
    assert_eq!(admin.renew(h.state()).await, Ok(()));
    assert_eq!(
        h.release(&format!("/api/v1/hls/{admin_session}")).await,
        StatusCode::NO_CONTENT
    );
    h.settled().await;
}

/// The link's removal refuses renewal in SQL, wherever the session runs:
/// another node's unlink ends this node's session at its next renewal.
/// A user delete ends every session of the user here (waited for up to
/// the hang guard: the 10 s production wait is policy, not what this proves).
#[tokio::test]
async fn a_removed_link_refuses_renewal_and_a_user_delete_ends_everything() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    let (_, own) = play(&h, "tv-own").await;
    assert_eq!(own.renew(h.state()).await, Ok(()));
    // Another node removed the link: nothing ended it here.
    h.state()
        .store
        .delete_plex_account(h.viewer)
        .await
        .expect("unlink elsewhere");
    assert_eq!(own.renew(h.state()).await, Err("revoked"));
    assert!(!own.serving(clock_ms()));
    own.request_end("revoked");
    ended(&h, &own).await;

    // Linked again; one session as themselves, one as the administrator.
    h.state()
        .store
        .put_plex_account(&link(h.state(), h.viewer, "acct", "account-token"))
        .await
        .expect("relink");
    a.tv.set(Mode::Listed);
    let (_, own) = play(&h, "tv-own-2").await;
    a.tv.set(Mode::NotListed);
    h.state().plex_accounts.evict(h.viewer);
    let (_, admin) = play(&h, "tv-admin").await;
    assert_eq!(
        (own.account.source, admin.account.source),
        (TokenSource::Viewer, TokenSource::Admin)
    );
    assert!(
        h.state()
            .sharing
            .plex_sessions
            .end_for_deleted_user(h.viewer, END_BOUND)
            .await
    );
    ended(&h, &own).await;
    ended(&h, &admin).await;
}

/// An administrator's delete of a user signs this server out of the Plex
/// account that user had linked, in the background, once the delete
/// succeeds. A delete refused because it would remove the last admin signs
/// no one out.
#[tokio::test]
async fn deleting_a_user_signs_out_of_their_plex_account_and_a_refused_delete_does_not() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    let deleting = h
        .state()
        .store
        .create_user("plex-deleting-admin", "fixture-hash", true)
        .await
        .expect("deleting admin");
    let login = "plex-deleting-admin-login";
    h.state()
        .store
        .create_token(&plurx_core::auth::hash_token(login), deleting.id, None)
        .await
        .expect("login");

    // Demoted by a concurrent edit after the delete authenticated it as an
    // administrator and before the delete is written: the importing
    // administrator is then the last admin. The edit holds the write lock
    // while the request authenticates (a read), and commits once the
    // request is waiting to write.
    let mut held = writer(&h);
    let demotion = held
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .expect("write lock");
    demotion
        .execute(
            "UPDATE users SET is_admin=0 WHERE id=?1",
            rusqlite::params![deleting.id],
        )
        .expect("demote");
    let last_admin = format!("/api/v1/users/{}", a.admin);
    let ((status, _, body, _), ()) = tokio::join!(
        h.call_as(login, Method::DELETE, &last_admin, VIEWER, &[], None,),
        async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            demotion.commit().expect("commit demotion");
        }
    );
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert!(h
        .state()
        .store
        .get_user(a.admin)
        .await
        .expect("read")
        .is_some());
    writer(&h)
        .execute(
            "UPDATE users SET is_admin=1 WHERE id=?1",
            rusqlite::params![deleting.id],
        )
        .expect("promote again");

    let (status, _, body, _) = h
        .call_as(
            login,
            Method::DELETE,
            &format!("/api/v1/users/{}", h.viewer),
            VIEWER,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let signed_out = || a.tv.signout_tokens.lock().expect("signout tokens").clone();
    let deadline = tokio::time::Instant::now() + END_BOUND;
    while signed_out().is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Give a stray sign-out from the refused delete time to arrive too.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        signed_out(),
        vec!["account-token".to_owned()],
        "only the deleted user's account is signed out"
    );
}

/// A successor keeps its predecessor's account, even when a fresh choice
/// would now give another one.
#[tokio::test]
async fn a_successor_keeps_its_predecessors_account() {
    use super::successors::{ask_until_settled, exchange, offered, playing};
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    let (answer, predecessor) = playing(&h, "tv-switch").await;
    let held = h
        .state()
        .sharing
        .plex_sessions
        .get(predecessor)
        .expect("registered");
    assert_eq!(held.account.source, TokenSource::Viewer);
    a.tv.set(Mode::NotListed);
    h.state().plex_accounts.evict(h.viewer);
    let asked = a.tv.asked();
    let (status, _) =
        super::successors::control(&h, predecessor, &exchange(&answer, 2, 480, true, None)).await;
    assert_eq!(status, StatusCode::OK);
    let (offer, _) = ask_until_settled(&h, &answer, predecessor, 3, 480).await;
    let (_, successor) = offered(&offer);
    let next = h
        .state()
        .sharing
        .plex_sessions
        .get(successor)
        .expect("registered");
    assert_eq!(next.account.source, TokenSource::Viewer);
    assert_eq!(next.account.account_uuid.as_deref(), Some("acct"));
    let recorded = row(&h, next.incarnation).await;
    assert_eq!(recorded.playing_account, format!("viewer:{}", h.viewer));
    assert_eq!(recorded.playing_account_uuid.as_deref(), Some("acct"));
    assert!(h.pms.tokens(DECISION).iter().all(|t| t == VIEWER_TOKEN));
    assert_eq!(a.tv.asked(), asked, "a successor never asks plex.tv");
    assert_eq!(
        h.release(&format!("/api/v1/hls/{predecessor}")).await,
        StatusCode::NO_CONTENT
    );
    h.settled().await;
}

/// A test's own connection to the node's database. The node keeps writing
/// (renewals, timelines) while a test edits rows, so the test waits for its
/// lock like any other writer instead of failing busy.
fn writer(h: &Harness) -> rusqlite::Connection {
    let connection = rusqlite::Connection::open(h.receiver.path()).expect("writer");
    connection.busy_timeout(END_BOUND).expect("busy timeout");
    connection
}

/// The sweep stops an orphan with the token of the account it played as,
/// and never with another account's.
///
/// The orphan's actor is still alive in this process and, once
/// `RENEW_EVERY` passes on a loaded machine, ends itself with its own
/// in-memory token. So each stop is checked by the incarnation it names,
/// and the no-token case is proven on `token_for_row`, which the sweep
/// consults, rather than by counting stops.
#[tokio::test]
async fn the_sweep_stops_a_viewers_orphan_with_their_own_token_or_not_at_all() {
    use super::super::super::sweep::{sweep_once, token_for_row, Attempts};
    let mut h = harness().await;
    let _a = viewers(&mut h).await;
    let stops_of = |h: &Harness, incarnation: Uuid| -> Vec<String> {
        let incarnation = incarnation.to_string();
        h.pms
            .tokens
            .lock()
            .expect("tokens")
            .iter()
            .filter(|(uri, _)| uri.starts_with(STOP) && uri.contains(&incarnation))
            .map(|(_, token)| token.clone())
            .collect()
    };
    let (_, first) = play(&h, "tv-orphan").await;
    h.state().sharing.plex_sessions.remove(first.session_id);
    writer(&h)
        .execute(
            "UPDATE media_sessions SET lease_expires_at_ms=?1 WHERE incarnation_id=?2",
            rusqlite::params![clock_ms() - 1, first.incarnation.to_string()],
        )
        .expect("lapse");
    sweep_once(h.state(), &mut Attempts::new()).await;
    assert!(h
        .state()
        .store
        .unsettled_plex_sessions(16)
        .await
        .expect("rows")
        .iter()
        .all(|row| row.incarnation_id != first.incarnation));
    let stops = stops_of(&h, first.incarnation);
    assert!(!stops.is_empty(), "the orphan was stopped");
    assert!(stops.iter().all(|t| t == VIEWER_TOKEN), "{stops:?}");

    // The row's account is the viewer's link: the sweep would use their
    // token. Re-linked to another Plex account, there is none for the row,
    // so the sweep sends no stop (never the administrator's token).
    let (_, second) = play(&h, "tv-orphan-2").await;
    let recorded = row(&h, second.incarnation).await;
    let import = h
        .state()
        .store
        .sharing_import(h.import)
        .await
        .expect("import")
        .expect("present");
    let reader = PlexReader::open(
        &h.state().sharing.plex,
        &h.state().sharing.key,
        h.state(),
        &import,
    )
    .await
    .expect("reader");
    assert_eq!(
        token_for_row(h.state(), &reader, &recorded)
            .await
            .map(|t| t.expose().to_owned())
            .as_deref(),
        Some(VIEWER_TOKEN)
    );
    h.state()
        .store
        .put_plex_account(&link(h.state(), h.viewer, "acct-2", "account-token"))
        .await
        .expect("relink");
    assert!(token_for_row(h.state(), &reader, &recorded).await.is_none());
    h.state().sharing.plex_sessions.remove(second.session_id);
    writer(&h)
        .execute(
            "UPDATE media_sessions SET lease_expires_at_ms=?1 WHERE incarnation_id=?2",
            rusqlite::params![clock_ms() - 1, second.incarnation.to_string()],
        )
        .expect("lapse");
    sweep_once(h.state(), &mut Attempts::new()).await;
    let stops = stops_of(&h, second.incarnation);
    assert!(
        stops.iter().all(|t| t == VIEWER_TOKEN),
        "no stop under another account: {stops:?}"
    );
}

/// A 403 under the playing token ends the session and keeps the viewer's
/// token; a 401 ends it and forgets the token. Neither reaches the client
/// as 401/403.
#[tokio::test]
async fn a_refused_request_and_a_rejected_token_both_end_the_session() {
    let mut h = harness().await;
    let a = viewers(&mut h).await;
    let (first, one) = play(&h, "tv-1").await;
    let (second, two) = play(&h, "tv-2").await;
    let access = || async {
        h.state()
            .plex_accounts
            .server_access(h.viewer, &a.tv.client_identifier)
            .await
            .expect("access")
    };
    h.pms
        .refused
        .lock()
        .expect("refused")
        .insert(VIEWER_TOKEN.into(), StatusCode::FORBIDDEN);
    assert_eq!(fetch(&h, first).await, StatusCode::NOT_FOUND);
    ended(&h, &one).await;
    let (listed, fresh) = access().await;
    assert!(matches!(listed, ServerAccess::Listed { .. }));
    assert!(!fresh, "a 403 keeps the viewer's token");

    h.pms
        .refused
        .lock()
        .expect("refused")
        .insert(VIEWER_TOKEN.into(), StatusCode::UNAUTHORIZED);
    assert_eq!(fetch(&h, second).await, StatusCode::NOT_FOUND);
    ended(&h, &two).await;
    let (_, fresh) = access().await;
    assert!(fresh, "a 401 forgets the viewer's token");
    // Later requests answer as an ended route.
    let (status, _, _, _) = h
        .call(
            Method::GET,
            &format!("/api/v1/hls/{second}/index.m3u8"),
            VIEWER,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

mod scrobble;
