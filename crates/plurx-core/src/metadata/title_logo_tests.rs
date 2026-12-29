use std::sync::{Arc, Mutex};

use axum::extract::Path as UrlPath;
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Json;
use serde_json::{json, Value};
use tokio::sync::Notify;

use super::*;
use crate::domain::{ItemKind, LibraryKind, MetadataPatch, NewItem, NewLibrary};
use crate::metadata::budget::ProviderBudget;
use crate::metadata::{enrich_library, Provider};
use crate::store::background_jobs_provider::{ProviderBudgetAction, ProviderBudgetOutcome};
use crate::store::title_logos::{ABSENT_RETRY_SECS, FAILED_RETRY_SECS};
use crate::store::{LibraryStore, MediaStore, SqliteStore};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nwordmark";
/// Long for a loopback answer, short for a test that has to reach it.
const SHORT: Duration = Duration::from_millis(500);

/// What one mock route does with a request.
#[derive(Clone)]
enum Answer {
    Json(Value),
    File(&'static [u8]),
    Status(u16),
    RetryAfter(u64),
    /// Says that the request arrived, then never answers it.
    Stall(Arc<Notify>),
}

impl Answer {
    async fn respond(self) -> Response {
        match self {
            Self::Json(body) => Json(body).into_response(),
            Self::File(bytes) => bytes.into_response(),
            Self::Status(code) => StatusCode::from_u16(code).expect("status").into_response(),
            Self::RetryAfter(seconds) => (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, seconds.to_string())],
            )
                .into_response(),
            Self::Stall(arrived) => {
                arrived.notify_one();
                std::future::pending().await
            }
        }
    }
}

/// A TMDB mock. Every title's image list and image file get the same answers,
/// except that `/original/1.png` can differ. Requests are recorded in order.
struct Mock {
    base: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Mock {
    async fn start(list: Answer, file: Answer) -> Self {
        Self::with_first_file(list, file.clone(), file).await
    }

    async fn with_first_file(list: Answer, first: Answer, file: Answer) -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        let images = move |UrlPath(id): UrlPath<i64>| {
            // `/en.png` in a fixture stands for a file named by the title.
            let answer = match list.clone() {
                Answer::Json(body) => {
                    let body = body.to_string().replace("/en.png", &format!("/{id}.png"));
                    Answer::Json(serde_json::from_str(&body).expect("fixture"))
                }
                other => other,
            };
            answer.respond()
        };
        let movie = json!({ "id": 1, "title": "The Matrix", "release_date": "1999-03-30" });
        let results = json!({ "results": [movie.clone()] });
        let app = axum::Router::new()
            .route(
                "/search/movie",
                get(move || Answer::Json(results.clone()).respond()),
            )
            .route(
                "/movie/{id}",
                get(move || Answer::Json(movie.clone()).respond()),
            )
            .route("/movie/{id}/images", get(images.clone()))
            .route("/tv/{id}/images", get(images))
            .route(
                "/original/{file}",
                get(move |UrlPath(name): UrlPath<String>| {
                    if name == "1.png" { &first } else { &file }
                        .clone()
                        .respond()
                }),
            )
            .layer(axum::middleware::from_fn(
                move |uri: Uri, request: axum::extract::Request, next: axum::middleware::Next| {
                    log.lock().expect("log").push(uri.path().to_owned());
                    next.run(request)
                },
            ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        tokio::spawn(async move { axum::serve(listener, app).await });
        Self { base, requests }
    }

    fn client(&self) -> TmdbClient {
        TmdbClient::new("k").with_base(&self.base, &self.base)
    }

    fn paths(&self) -> Vec<String> {
        self.requests.lock().expect("log").clone()
    }
}

fn english_logo() -> Answer {
    Answer::Json(json!({ "logos": [
        { "file_path": "/en.png", "iso_639_1": "en", "vote_average": 5.0, "vote_count": 3 }
    ] }))
}

struct Fixture {
    store: SqliteStore,
    library: i64,
    dir: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        let store = SqliteStore::open_in_memory().expect("store");
        let library = store
            .create_library(&NewLibrary {
                name: "Titles".into(),
                kind: LibraryKind::Movies,
                paths: vec!["/titles".into()],
                anime: false,
            })
            .await
            .expect("library")
            .id;
        let root = std::fs::canonicalize(std::env::temp_dir()).expect("temporary root");
        let dir = tempfile::tempdir_in(root).expect("artwork directory");
        Self {
            store,
            library,
            dir,
        }
    }

    async fn add(&self, kind: ItemKind, title: &str) -> i64 {
        self.store
            .insert_item(&NewItem {
                library_id: self.library,
                kind,
                parent_id: None,
                title: title.into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item")
    }

    /// `count` movies with TMDB ids 1, 2, …, in the order a pass takes them.
    async fn matched(count: i64) -> (Self, Vec<i64>) {
        let fixture = Self::new().await;
        let mut items = Vec::new();
        for tmdb_id in (1..=count).rev() {
            let item = fixture.add(ItemKind::Movie, "Movie").await;
            fixture.rematch(item, tmdb_id).await;
            items.insert(0, item);
        }
        (fixture, items)
    }

    async fn rematch(&self, item: i64, tmdb_id: i64) {
        let patch = MetadataPatch {
            tmdb_id: Some(tmdb_id),
            enriched: true,
            ..Default::default()
        };
        self.store
            .apply_metadata(item, &patch)
            .await
            .expect("match");
    }

    /// The titles a pass starting `later` seconds from now would ask about.
    async fn due(&self, later: i64) -> Vec<TitleLogoCandidate> {
        self.store
            .title_logo_candidates(unix_now() + later, 10)
            .await
            .expect("candidates")
    }

    async fn pass(&self, client: &TmdbClient) -> usize {
        let store = PublicationStore::unfenced(&self.store);
        fetch_within(&store, client, self.dir.path(), &self.due(0).await, SHORT).await
    }

    async fn logo(&self, item: i64) -> Option<String> {
        self.store.title_logo(item).await.expect("read")
    }
}

#[tokio::test]
async fn enrichment_asks_for_no_logo_and_the_pass_after_it_does() {
    let fixture = Fixture::new().await;
    let item = fixture.add(ItemKind::Movie, "The Matrix").await;
    let mock = Mock::start(english_logo(), Answer::File(PNG)).await;
    assert!(fixture.due(0).await.is_empty(), "not matched yet");

    let report = enrich_library(
        &fixture.store,
        &mock.client(),
        fixture.dir.path(),
        None,
        false,
        None,
    )
    .await;
    assert_eq!((report.matched, report.errors), (1, 0));
    assert_eq!(mock.paths(), ["/search/movie", "/movie/1"]);

    assert_eq!(fixture.pass(&mock.client()).await, 1);
    assert_eq!(mock.paths()[2..], ["/movie/1/images", "/original/1.png"]);
    let filename = fixture.logo(item).await.expect("logo");
    assert!(filename.starts_with(&format!("{item}-logo-c")) && filename.ends_with(".png"));
    assert_eq!(
        std::fs::read(fixture.dir.path().join(&filename)).expect("file"),
        PNG
    );
    assert!(fixture.due(i64::from(u32::MAX)).await.is_empty(), "settled");
}

#[tokio::test]
async fn a_show_is_asked_about_as_a_show() {
    let fixture = Fixture::new().await;
    let item = fixture.add(ItemKind::Show, "Thrones").await;
    fixture.rematch(item, 1399).await;
    let mock = Mock::start(english_logo(), Answer::File(PNG)).await;
    assert_eq!(fixture.pass(&mock.client()).await, 1);
    assert_eq!(mock.paths(), ["/tv/1399/images", "/original/1399.png"]);
}

#[tokio::test]
async fn a_title_without_a_logo_is_recorded_and_not_asked_again() {
    let (fixture, items) = Fixture::matched(1).await;
    let mock = Mock::start(Answer::Json(json!({ "logos": [] })), Answer::File(PNG)).await;
    assert_eq!(fixture.pass(&mock.client()).await, 0);
    assert_eq!(fixture.logo(items[0]).await, None);
    assert!(fixture.due(ABSENT_RETRY_SECS - 60).await.is_empty());
    assert_eq!(fixture.due(ABSENT_RETRY_SECS + 60).await.len(), 1);
}

/// A file that is missing, refused or not a PNG is that title's own trouble:
/// it waits a day and the next title gets its logo. The image host takes no
/// key, so even its 401 and 403 say nothing about ours.
#[tokio::test]
async fn a_logo_file_that_cannot_be_had_costs_only_its_own_title() {
    for first in [
        Answer::Status(401),
        Answer::Status(403),
        Answer::Status(404),
        Answer::File(b"<svg/>"),
    ] {
        let (fixture, items) = Fixture::matched(2).await;
        let mock = Mock::with_first_file(english_logo(), first, Answer::File(PNG)).await;
        assert_eq!(fixture.pass(&mock.client()).await, 1);
        assert_eq!(fixture.logo(items[0]).await, None);
        assert!(fixture.logo(items[1]).await.is_some());
        assert!(fixture.due(0).await.is_empty(), "not on the next pass");
        let tomorrow = fixture.due(FAILED_RETRY_SECS + 60).await;
        assert_eq!(tomorrow.len(), 1);
        assert_eq!(tomorrow[0].item_id, items[0]);
    }
}

/// A key the API refuses ends the pass and marks nothing.
#[tokio::test]
async fn a_refused_key_stops_the_pass_and_marks_nothing() {
    for status in [401, 403] {
        let (fixture, _) = Fixture::matched(3).await;
        let mock = Mock::start(Answer::Status(status), Answer::File(PNG)).await;
        assert_eq!(fixture.pass(&mock.client()).await, 0);
        assert_eq!(mock.paths(), ["/movie/1/images"]);
        assert_eq!(fixture.due(0).await.len(), 3);
    }
}

/// A host that stops answering costs one deadline, not one per title. The
/// title that met it waits a day, so it does not lead the next pass too.
///
/// The clock skips the deadline only once a request has reached the stalled
/// route, so a slow machine has the whole real deadline to get there. One
/// deadline is proved by what was asked: a pass that went on would ask about
/// the next title.
#[tokio::test]
async fn a_stalled_host_ends_the_pass_and_marks_only_the_title_that_met_it() {
    let arrived = Arc::new(Notify::new());
    let stall = Answer::Stall(Arc::clone(&arrived));
    for (list, file, asked) in [
        (stall.clone(), Answer::File(PNG), &["/movie/1/images"][..]),
        (
            english_logo(),
            stall,
            &["/movie/1/images", "/original/1.png"][..],
        ),
    ] {
        let (fixture, items) = Fixture::matched(3).await;
        let mock = Mock::start(list, file).await;
        let client = mock.client();
        let store = PublicationStore::unfenced(&fixture.store);
        let titles = fixture.due(0).await;
        let pass = fetch_title_logos(&store, &client, fixture.dir.path(), &titles);
        tokio::pin!(pass);
        let stored = loop {
            tokio::select! {
                stored = &mut pass => break stored,
                () = arrived.notified() => {
                    tokio::time::pause();
                    tokio::time::advance(TITLE_LOGO_DEADLINE).await;
                    tokio::time::resume();
                }
            }
        };
        assert_eq!(stored, 0);
        assert_eq!(mock.paths(), asked);
        let due = fixture.due(0).await;
        assert_eq!(
            due.iter().map(|title| title.item_id).collect::<Vec<_>>(),
            items[1..],
            "the next pass starts with the next title"
        );
    }
}

/// Told to come back much later, by the API or by the image host, the pass
/// ends and marks nothing, also when its deadline falls inside the wait.
#[tokio::test]
async fn a_long_retry_after_ends_the_pass_and_marks_nothing() {
    for (list, file, asked) in [
        (Answer::RetryAfter(3600), Answer::File(PNG), 1),
        (english_logo(), Answer::RetryAfter(3600), 2),
    ] {
        let (fixture, _) = Fixture::matched(3).await;
        let mock = Mock::start(list, file).await;
        assert_eq!(fixture.pass(&mock.client()).await, 0);
        assert_eq!(mock.paths().len(), asked);
        assert_eq!(fixture.due(0).await.len(), 3);
    }
}

/// The same for a cooldown another job earned: nothing is even sent.
#[tokio::test]
async fn a_shared_cooldown_ends_the_pass_and_marks_nothing() {
    struct Cooling;
    #[async_trait::async_trait]
    impl ProviderBudget for Cooling {
        async fn update(
            &self,
            _: Provider,
            _: ProviderBudgetAction,
        ) -> Result<ProviderBudgetOutcome, crate::error::StoreError> {
            Ok(ProviderBudgetOutcome::Wait {
                until_ms: crate::cluster::coordination::unix_ms().expect("clock") + 3_600_000,
            })
        }
    }
    let (fixture, _) = Fixture::matched(3).await;
    let mock = Mock::start(english_logo(), Answer::File(PNG)).await;
    let client = mock.client().with_budget(Some(Arc::new(Cooling)));
    assert_eq!(fixture.pass(&client).await, 0);
    assert!(mock.paths().is_empty());
    assert_eq!(fixture.due(0).await.len(), 3);
}

/// Nothing listens: the host is down for every title, so none is marked.
#[tokio::test]
async fn an_unreachable_host_ends_the_pass_and_marks_nothing() {
    let (fixture, _) = Fixture::matched(3).await;
    let client = TmdbClient::new("k").with_base("http://127.0.0.1:1", "http://127.0.0.1:1");
    let store = PublicationStore::unfenced(&fixture.store);
    let titles = fixture.due(0).await;
    // The client's own retries must finish, so the real deadline applies.
    let stored = fetch_title_logos(&store, &client, fixture.dir.path(), &titles).await;
    assert_eq!(stored, 0);
    assert_eq!(fixture.due(0).await.len(), 3);
}

/// Fix Match can change a title while its logo is on the way: the answer for
/// the old match is refused and the new one is still to be asked about.
#[tokio::test]
async fn a_title_rematched_under_the_pass_keeps_no_stale_logo() {
    let (fixture, items) = Fixture::matched(1).await;
    let mock = Mock::start(english_logo(), Answer::File(PNG)).await;
    let titles = fixture.due(0).await;
    fixture.rematch(items[0], 2).await;
    let store = PublicationStore::unfenced(&fixture.store);
    let stored = fetch_title_logos(&store, &mock.client(), fixture.dir.path(), &titles).await;
    assert_eq!(stored, 0);
    assert_eq!(fixture.logo(items[0]).await, None);
    assert_eq!(fixture.due(0).await[0].tmdb_id, 2);
}
