//! The receiving switches are independent (Plex plan §11): a Plex import
//! follows `plex_source_enabled` and a Cinema import `sharing_enabled`. These
//! tests drive the receiver routes that list or serve imports of either kind
//! through the public router, for every combination of the two switches.

use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Request, StatusCode};
use plurx_core::secrets::SharingSecretPurpose;
use plurx_core::sharing::SourceId;
use plurx_core::sharing::{Assignment, Endpoint, ImportOutcome, MutationOutcome, NewImport};
use plurx_core::store::keys::{PLEX_SOURCE_ENABLED, SHARING_ENABLED};
use plurx_core::store::sharing_catalogue::{RemoteWatch, RemoteWatchUpdate};
use plurx_plex::net::ConnectionClass;
use plurx_plex::ServerTarget;
use serde_json::Value;
use tower::ServiceExt;
use uuid::Uuid;

use super::test_support::{receiver, serve, Receiver};
use crate::http::error::ApiErrorCode;
use crate::state::{clock_ms, AppState};

/// Every combination of the two switches, Cinema first.
const MATRIX: [(bool, bool); 4] = [(true, true), (true, false), (false, true), (false, false)];

const LOGIN: &str = "switch-matrix-login";

/// A receiver with one viewer, an active Plex import of the fake server
/// with its Movies library assigned to the viewer, and the viewer's login.
struct Fixture {
    receiver: Receiver,
    viewer: i64,
    plex: Uuid,
    _cache: tempfile::TempDir,
}

impl Fixture {
    fn state(&self) -> &AppState {
        &self.receiver.state
    }

    async fn switches(&self, cinema: bool, plex: bool) {
        for (key, on) in [(SHARING_ENABLED, cinema), (PLEX_SOURCE_ENABLED, plex)] {
            self.state()
                .store
                .put_setting(key, if on { "true" } else { "false" })
                .await
                .expect("switch");
        }
    }

    async fn get(&self, uri: &str) -> (StatusCode, Option<&'static str>, Value) {
        let mut request = Request::builder()
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {LOGIN}"))
            .extension(crate::SharingConnectionCancellation::new())
            .body(Body::empty())
            .expect("request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_000))));
        let response = crate::http::router(self.state().clone())
            .oneshot(request)
            .await
            .expect("response");
        let status = response.status();
        let code = response
            .extensions()
            .get::<ApiErrorCode>()
            .map(|c| c.code());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (
            status,
            code,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn put(&self, uri: &str, body: &Value) {
        let mut request = Request::builder()
            .method("PUT")
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {LOGIN}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .expect("request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_000))));
        let response = crate::http::router(self.state().clone())
            .oneshot(request)
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::NO_CONTENT, "{uri} {body}");
    }

    /// An active Cinema import whose Source cannot be reached, with
    /// `library` assigned to the viewer.
    async fn cinema_import(&self, library: &str) -> Uuid {
        let state = self.state();
        let import = Uuid::new_v4();
        let credential = crate::sharing::ImportCredential::encode(
            &plurx_core::sharing::new_secret().expect("credential"),
            Uuid::new_v4(),
            1000,
            "Fixture B",
            2000,
            None,
        )
        .expect("credential");
        let seal = |purpose, text: &str| {
            state
                .sharing
                .key
                .seal_sharing(purpose, self.receiver.local.server_id, import, text)
                .expect("seal")
        };
        assert_eq!(
            state
                .store
                .create_share_import(NewImport {
                    id: import,
                    source: plurx_core::sharing::SharingIdentity {
                        server_id: Uuid::new_v4(),
                        catalogue_epoch: Uuid::new_v4(),
                        created_at_ms: 1000,
                    },
                    source_name: "Cinema Source".into(),
                    claim_id: Uuid::new_v4(),
                    credential: seal(SharingSecretPurpose::Credential, credential.expose()),
                    claim_secret: seal(SharingSecretPurpose::Claim, "synthetic-claim"),
                    endpoints: vec![Endpoint {
                        ipv4: "100.101.102.103".parse().expect("address"),
                        ipv6: None,
                        ts_fqdn: "offline.fixture.ts.net".into(),
                        port: 1,
                        spki_sha256: "a".repeat(64),
                    }],
                    now_ms: 1000,
                })
                .await
                .expect("Cinema import"),
            ImportOutcome::Created
        );
        state
            .store
            .settle_share_claim(import, Uuid::new_v4(), true, 1001)
            .await
            .expect("active");
        self.assign(import, library).await;
        import
    }

    async fn assign(&self, import: Uuid, library: &str) {
        let state = self.state();
        let summary = state
            .store
            .sharing_import(import)
            .await
            .expect("import")
            .expect("present")
            .summary;
        assert!(matches!(
            state
                .store
                .assign_share_viewers(
                    import,
                    summary.assignment_generation,
                    vec![Assignment {
                        library_id: SourceId::parse(library).expect("id"),
                        user_id: self.viewer,
                    }],
                    clock_ms(),
                )
                .await
                .expect("assign"),
            MutationOutcome::Applied
        ));
    }

    /// One unfinished title of `library` in this viewer's own history.
    async fn history(&self, import: Uuid, library: &str) {
        let summary = self
            .state()
            .store
            .sharing_import(import)
            .await
            .expect("import")
            .expect("present")
            .summary;
        self.state()
            .store
            .save_remote_watch(RemoteWatchUpdate {
                import_id: import,
                library_id: SourceId::parse(library).expect("id"),
                item_id: SourceId::parse("1").expect("id"),
                user_id: self.viewer,
                lifecycle_generation: summary.lifecycle_generation,
                assignment_generation: summary.assignment_generation,
                progress: RemoteWatch {
                    position_ms: 1000,
                    duration_ms: Some(60_000),
                    watched: false,
                    sequence: 1,
                    updated_at_ms: clock_ms(),
                },
            })
            .await
            .expect("history");
    }
}

async fn fixture() -> Fixture {
    let mut receiver = receiver().await;
    let cache = crate::test_tempdir().expect("art cache");
    let runtime = cache
        .path()
        .canonicalize()
        .expect("canonical cache")
        .join("runtime");
    std::fs::create_dir(&runtime).expect("runtime cache");
    receiver.state.runtime_cache_dir = runtime;
    let state = &receiver.state;
    let viewer = state
        .store
        .create_user("switch-matrix-viewer", "fixture-hash", false)
        .await
        .expect("viewer")
        .id;
    state
        .store
        .create_token(&plurx_core::auth::hash_token(LOGIN), viewer, None)
        .await
        .expect("login");
    let plex = crate::http::plex_import_test_fixture(state, viewer).await;
    let record = state
        .store
        .plex_import(plex)
        .await
        .expect("record")
        .expect("present");
    let (base, _) = serve().await;
    state.sharing.plex.pin_selection(
        plex,
        ServerTarget {
            base_url: base,
            resolve: None,
            class: ConnectionClass::Local,
        },
        record.updated_at_ms,
    );
    let fixture = Fixture {
        receiver,
        viewer,
        plex,
        _cache: cache,
    };
    fixture.assign(plex, "1").await;
    fixture
}

fn listed(body: &Value, list: &str) -> Vec<Uuid> {
    let mut imports = body[list]
        .as_array()
        .expect("list")
        .iter()
        .map(|entry| {
            entry["import_id"]
                .as_str()
                .expect("import")
                .parse()
                .expect("id")
        })
        .collect::<Vec<Uuid>>();
    imports.sort();
    imports.dedup();
    imports
}

/// Plex art is served while the Plex switch is on, whatever the Cinema
/// switch says, and refused while it is off; Cinema art still follows the
/// Cinema switch alone, before any authority proof.
///
/// Regression-Test: the art handler and `receiver_art_content_current`
/// required `sharing_enabled`, so Plex art failed on a Plex-only receiver.
#[tokio::test]
async fn plex_art_follows_the_plex_switch_and_cinema_art_the_cinema_switch() {
    let _serial = crate::http::shared_artwork::ART_FIXTURES.lock().await;
    let f = fixture().await;
    f.switches(false, true).await;
    let (status, _, item) = f
        .get(&format!("/api/v1/shared/imports/{}/items/1", f.plex))
        .await;
    assert_eq!(status, StatusCode::OK, "{item}");
    let poster = item["item"]["poster_url"]
        .as_str()
        .or_else(|| item["poster_url"].as_str())
        .expect("a Plex poster")
        .to_owned();
    for (cinema, plex) in MATRIX {
        f.switches(cinema, plex).await;
        let (status, code, _) = f.get(&poster).await;
        if plex {
            assert_eq!(status, StatusCode::OK, "cinema {cinema}: {code:?}");
        } else {
            assert_eq!(
                (status, code),
                (StatusCode::NOT_FOUND, Some("sharing_art_not_found")),
                "cinema {cinema}"
            );
        }
    }

    // A Cinema import's art: with its switch off it is refused before any
    // proof, as before; with it on the request reaches the authority and
    // the unreachable Source's proof.
    let cinema = f.cinema_import("1").await;
    let lifecycle = f
        .state()
        .store
        .sharing_import(cinema)
        .await
        .expect("import")
        .expect("present")
        .summary;
    let source = plurx_core::sharing_catalogue_details::CatalogueRevisionKey::open(
        &f.state().sharing.key,
        plurx_core::sharing::SharingIdentity {
            server_id: lifecycle.source_server_id,
            catalogue_epoch: lifecycle.catalogue_epoch,
            created_at_ms: 1000,
        },
        &plurx_core::sharing_catalogue_details::CatalogueRevisionKey::generate_sealed(
            &f.state().sharing.key,
            plurx_core::sharing::SharingIdentity {
                server_id: lifecycle.source_server_id,
                catalogue_epoch: lifecycle.catalogue_epoch,
                created_at_ms: 1000,
            },
        )
        .expect("Source key"),
    )
    .expect("open");
    let now = clock_ms();
    let library = SourceId::parse("1").expect("id");
    let reference = plurx_core::sharing_artwork::ReceiverArtReference {
        item: plurx_core::sharing_catalogue::SharedReference {
            import_id: cinema,
            server_id: lifecycle.source_server_id,
            catalogue_epoch: lifecycle.catalogue_epoch,
            library_id: library.clone(),
            item_id: library.clone(),
        },
        user_id: f.viewer,
        lifecycle_generation: lifecycle.lifecycle_generation,
        source: source
            .issue_art(
                &plurx_core::sharing_artwork::SourceArtReference {
                    server_id: lifecycle.source_server_id,
                    catalogue_epoch: lifecycle.catalogue_epoch,
                    grant_id: lifecycle.remote_grant_id.expect("grant"),
                    library_id: library.clone(),
                    item_id: library,
                    kind: plurx_core::sharing_artwork::ArtKind::Poster,
                    variant: plurx_core::sharing_artwork::ArtVariant::W300,
                    expires_at_ms: plurx_core::sharing_artwork::artwork_expiry(now)
                        .expect("expiry"),
                },
                now,
            )
            .expect("Source resource"),
    };
    let url = f
        .receiver
        .locator_key()
        .await
        .issue_art(&reference, now)
        .expect("receiver resource")
        .url();
    for (cinema, plex) in MATRIX {
        f.switches(cinema, plex).await;
        let (status, code, _) = f.get(&url).await;
        if cinema {
            assert_ne!(status, StatusCode::OK, "the Source is unreachable");
            assert_ne!(code, Some("sharing_art_not_found"), "plex {plex}");
        } else {
            assert_eq!(
                (status, code),
                (StatusCode::NOT_FOUND, Some("sharing_art_not_found")),
                "plex {plex}"
            );
        }
    }
}

/// Continue-watching groups list only imports whose kind's switch is on,
/// and the index is refused only when both switches are off.
///
/// Regression-Test: the groups body had no Source scope and followed only
/// `sharing_enabled`, so a Plex group was listed with the Plex switch off
/// and nothing was listed on a Plex-only receiver.
#[tokio::test]
async fn continue_groups_list_only_imports_whose_switch_is_on() {
    let f = fixture().await;
    let cinema = f.cinema_import("12").await;
    f.history(f.plex, "1").await;
    f.history(cinema, "12").await;
    for (on_cinema, on_plex) in MATRIX {
        f.switches(on_cinema, on_plex).await;
        let (status, code, body) = f.get("/api/v1/shared/continue-watching").await;
        if !on_cinema && !on_plex {
            assert_eq!(
                (status, code),
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Some("sharing_body_authority_unavailable")
                )
            );
            continue;
        }
        assert_eq!(status, StatusCode::OK, "{on_cinema} {on_plex}: {body}");
        let mut expected = Vec::new();
        if on_cinema {
            expected.push(cinema);
        }
        if on_plex {
            expected.push(f.plex);
        }
        expected.sort();
        assert_eq!(listed(&body, "groups"), expected, "{on_cinema} {on_plex}");
        // One import's group follows that import's own switch.
        for (import, on) in [(cinema, on_cinema), (f.plex, on_plex)] {
            let (status, _, _) = f
                .get(&format!(
                    "/api/v1/shared/imports/{import}/continue-watching"
                ))
                .await;
            if on {
                assert_eq!(status, StatusCode::OK, "{import}");
            } else {
                assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{import}");
            }
        }
    }
}

/// The assigned-libraries index lists only imports whose kind's switch is
/// on; with nothing to list it answers while any switch is on.
///
/// Regression-Test: the index followed only `sharing_enabled` when it held
/// no Source scope, and a Plex import with its switch off refused the whole
/// index instead of being left out.
#[tokio::test]
async fn assigned_libraries_list_only_imports_whose_switch_is_on() {
    let f = fixture().await;
    for (cinema, plex) in MATRIX {
        f.switches(cinema, plex).await;
        let (status, code, body) = f.get("/api/v1/shared/libraries").await;
        if !cinema && !plex {
            assert_eq!(
                (status, code),
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Some("sharing_body_authority_unavailable")
                )
            );
            continue;
        }
        assert_eq!(status, StatusCode::OK, "{cinema} {plex}: {body}");
        let expected = if plex { vec![f.plex] } else { Vec::new() };
        assert_eq!(listed(&body, "libraries"), expected, "{cinema} {plex}");
    }

    // With a Cinema import assigned too, each import follows its own switch.
    // Its unreachable Source is not asked, so it cannot refuse the index.
    let cinema = f.cinema_import("12").await;
    for (on_cinema, on_plex) in MATRIX {
        f.switches(on_cinema, on_plex).await;
        let (status, code, body) = f.get("/api/v1/shared/libraries").await;
        if !on_cinema && !on_plex {
            assert_eq!(
                (status, code),
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Some("sharing_body_authority_unavailable")
                )
            );
            continue;
        }
        assert_eq!(status, StatusCode::OK, "{on_cinema} {on_plex}: {body}");
        let mut expected = Vec::new();
        if on_cinema {
            expected.push(cinema);
        }
        if on_plex {
            expected.push(f.plex);
        }
        expected.sort();
        assert_eq!(
            listed(&body, "libraries"),
            expected,
            "{on_cinema} {on_plex}"
        );
    }
}

/// Home lists the same imports, from what this server holds: each follows its
/// own switch, and one that is off hides its libraries without refusing Home.
#[tokio::test]
async fn home_places_only_imports_whose_switch_is_on() {
    let f = fixture().await;
    let cinema = f.cinema_import("12").await;
    for (on_cinema, on_plex) in MATRIX {
        f.switches(on_cinema, on_plex).await;
        let (status, _, mut body) = f.get("/api/v1/home/layout").await;
        assert_eq!(status, StatusCode::OK, "{on_cinema} {on_plex}: {body}");
        body["libraries"]
            .as_array_mut()
            .expect("libraries")
            .retain(|library| library["scope"] == "shared");
        let mut expected = Vec::new();
        if on_cinema {
            expected.push(cinema);
        }
        if on_plex {
            expected.push(f.plex);
        }
        expected.sort();
        assert_eq!(
            listed(&body, "libraries"),
            expected,
            "{on_cinema} {on_plex}"
        );
    }
}

/// A layout saved while a kind of share is off keeps the places it hid, in
/// order, so turning the switch on again restores them.
#[tokio::test]
async fn a_home_saved_while_a_switch_is_off_keeps_the_places_it_hid() {
    let f = fixture().await;
    f.switches(true, true).await;
    let (_, _, body) = f.get("/api/v1/home/layout").await;
    let plex = body["libraries"]
        .as_array()
        .expect("libraries")
        .iter()
        .find(|library| library["scope"] == "shared")
        .expect("the Plex library")["key"]
        .as_str()
        .expect("key")
        .to_owned();
    let entry = |key: &str, hidden: bool| serde_json::json!({"key": key, "hidden": hidden});
    let row = serde_json::json!({
        "entries": [entry("next_up", false), entry(&plex, false), entry("continue_watching", false)],
        "shortcuts": ["dest:live_tv"],
    });
    let tile = serde_json::json!({
        "entries": [entry("next_up", false), entry(&plex, true)],
        "shortcuts": ["dest:live_tv", plex, "dest:recordings"],
    });
    let first = serde_json::json!({
        "entries": [entry(&plex, false), entry("next_up", false)],
        "shortcuts": [],
    });
    for (placed, place) in [(row, "row"), (tile, "shortcut"), (first, "row")] {
        // With and without the shortcuts an older client leaves out.
        for old_client in [false, true] {
            f.switches(true, true).await;
            f.put("/api/v1/home/layout", &placed).await;
            let (_, _, before) = f.get("/api/v1/home/layout").await;

            f.switches(true, false).await;
            let (_, _, hidden) = f.get("/api/v1/home/layout").await;
            assert!(!hidden.to_string().contains(&plex), "{hidden}");
            let mut save = serde_json::json!({"entries": hidden["entries"]});
            if !old_client {
                save["shortcuts"] = hidden["shortcuts"].clone();
            }
            f.put("/api/v1/home/layout", &save).await;
            let (_, _, rows) = f.get("/api/v1/home/rows").await;
            assert!(!rows.to_string().contains(&plex), "{rows}");

            f.switches(true, true).await;
            let (_, _, after) = f.get("/api/v1/home/layout").await;
            assert_eq!(after["entries"], before["entries"], "{place} {old_client}");
            assert_eq!(
                after["shortcuts"], before["shortcuts"],
                "{place} {old_client}"
            );
            let library = after["libraries"]
                .as_array()
                .expect("libraries")
                .iter()
                .find(|library| library["key"] == plex.as_str())
                .expect("listed again");
            assert_eq!(library["place"], place);
        }
    }
}
