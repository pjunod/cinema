//! Fixtures shared by the Plex source tests.

use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use plurx_core::sharing::SharingIdentity;
use plurx_core::sharing_file_locators::FileLocatorKey;

use crate::state::AppState;

/// A receiver over a file-backed store whose file locator key is installed,
/// as coordinated activation would install it (it signs Plex art and
/// shared file locators).
pub(crate) struct Receiver {
    pub(crate) state: AppState,
    pub(crate) local: SharingIdentity,
    directory: tempfile::TempDir,
}

impl Receiver {
    /// The store's database, for a test that must age a row.
    pub(crate) fn path(&self) -> std::path::PathBuf {
        self.directory.path().join("receiver.sqlite")
    }

    pub(crate) async fn locator_key(&self) -> FileLocatorKey {
        let envelope = self
            .state
            .store
            .receiver_file_locator_key(self.local.server_id, self.local.catalogue_epoch)
            .await
            .expect("key read")
            .expect("installed");
        FileLocatorKey::open(&self.state.sharing.key, &self.local, &envelope).expect("key")
    }
}

pub(crate) async fn receiver() -> Receiver {
    let directory = tempfile::tempdir().expect("fixture directory");
    let path = directory.path().join("receiver.sqlite");
    let store: Arc<dyn plurx_core::store::Store> =
        Arc::new(plurx_core::store::SqliteStore::open(&path).expect("store"));
    let mut state = crate::http::test_app_state();
    state.store = store.clone();
    state.catalogue = plurx_core::store::CatalogueReader::authority(store);
    let local = state.store.sharing_identity(1000).await.expect("identity");
    let envelope = FileLocatorKey::generate_sealed(&state.sharing.key, &local).expect("key");
    let writer = rusqlite::Connection::open(&path).expect("writer");
    writer
        .execute_batch(plurx_core::store::sharing_file_locators::CANDIDATE_FILE_LOCATOR_KEY_SCHEMA)
        .expect("key schema");
    writer
        .execute(
            "INSERT INTO sharing_file_locator_keys VALUES(1,?1,?2,?3)",
            rusqlite::params![
                local.server_id.to_string(),
                local.catalogue_epoch.to_string(),
                envelope.as_stored()
            ],
        )
        .expect("install key");
    Receiver {
        state,
        local,
        directory,
    }
}

/// The Movies section UUID in the scrubbed captures.
pub(crate) const MOVIES_UUID: &str = "00000000-0000-4000-8000-000000000001";

/// A fake Plex Media Server over the scrubbed T0 captures (sections, items
/// and images). `rebuilt`
/// swaps the Movies section's UUID, as a rebuilt Plex database would.
#[derive(Clone, Default)]
pub(crate) struct Fake {
    pub(crate) rebuilt: Arc<Mutex<Option<String>>>,
}

fn fixture(name: &str) -> String {
    let path = format!(
        "{}/../plurx-plex/tests/fixtures/pms/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn answer(f: &Fake, h: &HeaderMap, name: &str) -> Response {
    if h.get("x-plex-token").is_none_or(|v| v != "server-token") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut body = fixture(name);
    if let Some(uuid) = f.rebuilt.lock().expect("lock").as_deref() {
        body = body.replace(MOVIES_UUID, uuid);
    }
    ([("content-type", "application/json")], body).into_response()
}

/// A listing capture as `/library/metadata` answers it: each item also names
/// its section, here Shows.
fn answer_in_shows(f: &Fake, h: &HeaderMap, name: &str) -> Response {
    if h.get("x-plex-token").is_none_or(|v| v != "server-token") {
        return answer(f, h, name);
    }
    let mut body: serde_json::Value = serde_json::from_str(&fixture(name)).expect("capture");
    for item in body["MediaContainer"]["Metadata"]
        .as_array_mut()
        .expect("items")
    {
        item["librarySectionID"] = 2.into();
    }
    axum::Json(body).into_response()
}

pub(crate) async fn serve() -> (String, Fake) {
    let fake = Fake::default();
    let app = axum::Router::new()
        .without_v07_checks()
        .route(
            "/photo/:/transcode",
            get(|h: HeaderMap| async move {
                if h.get("x-plex-token").is_none_or(|v| v != "server-token") {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                (
                    [("content-type", "image/jpeg")],
                    vec![0xff, 0xd8, 0xff, 0xd9],
                )
                    .into_response()
            }),
        )
        .route(
            "/library/sections",
            get(|State(f): State<Fake>, h: HeaderMap| async move { answer(&f, &h, "sections-A") }),
        )
        .route(
            "/library/sections/{key}/all",
            get(
                |State(f): State<Fake>, Path(key): Path<String>, h: HeaderMap| async move {
                    answer(
                        &f,
                        &h,
                        if key == "1" {
                            "section-movie-all"
                        } else {
                            "section-show-all"
                        },
                    )
                },
            ),
        )
        .route(
            "/library/metadata/{keys}",
            get(
                |State(f): State<Fake>, Path(keys): Path<String>, h: HeaderMap| async move {
                    match keys.as_str() {
                        "1" => answer(&f, &h, "metadata-movie-1"),
                        "2" => answer(&f, &h, "metadata-movie-2"),
                        "1,2" => answer(&f, &h, "metadata-batch"),
                        "3" => answer_in_shows(&f, &h, "section-show-all"),
                        "4" => answer_in_shows(&f, &h, "children-show"),
                        "5" => answer_in_shows(&f, &h, "children-season"),
                        _ => StatusCode::NOT_FOUND.into_response(),
                    }
                },
            ),
        )
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    (format!("http://{addr}"), fake)
}
