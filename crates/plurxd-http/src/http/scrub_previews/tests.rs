use super::*;
use crate::http::shared_source_assets::tests::{source_fixture_with, SourceFixture, JPEG};
use axum::body::to_bytes;
use plurx_core::store::keys;

/// A Source with a file of a known length and, when `ready` is not zero, a set
/// on disk as the sweep leaves it.
async fn fixture(ready: u32) -> SourceFixture {
    let mut fixture = source_fixture_with(7, false).await;
    fixture
        .writer()
        .execute("UPDATE files SET duration_ms=1000000 WHERE id=7", [])
        .expect("length");
    fixture.state.scrub_previews = ScrubPreviews::new(&fixture.state.runtime_cache_dir);
    if ready > 0 {
        let file = fixture.file().await;
        let generation = crate::scrub_previews::generation(&file);
        let dir = crate::scrub_previews::cache_root(&fixture.state.runtime_cache_dir)
            .join(format!("7-{generation}"));
        std::fs::create_dir_all(&dir).expect("set");
        let mut stored = serde_json::to_value(ScrubPreviews::nothing(&file)).expect("manifest");
        stored["ready_tiles"] = ready.into();
        stored["tile_width"] = 320.into();
        stored["tile_height"] = 180.into();
        stored["bytes"] = JPEG.len().into();
        stored["written_ms"] = 1.into();
        std::fs::write(dir.join("set.json"), stored.to_string()).expect("manifest");
        std::fs::write(dir.join("0.jpg"), JPEG).expect("sheet");
    }
    fixture
}

async fn manifest_of(fixture: &SourceFixture) -> serde_json::Value {
    let response = manifest_for_file(&fixture.state, &fixture.file().await).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let body = to_bytes(response.into_body(), MAX_MANIFEST_BYTES)
        .await
        .expect("body");
    serde_json::from_slice(&body).expect("manifest")
}

#[tokio::test]
async fn a_file_without_a_set_answers_the_same_shape_with_nothing_ready() {
    let fixture = fixture(0).await;
    let body = manifest_of(&fixture).await;
    assert_eq!(body["ready_tiles"], 0);
    assert_eq!(body["tile_count"], 120);
    assert_eq!(body["interval_ms"], 8_334);
    assert_eq!(body["columns"], 5);
    let file = fixture.file().await;
    let generation = crate::scrub_previews::generation(&file);
    let refused = sheet_for_file(&fixture.state, &file, &generation, 0).await;
    assert!(matches!(refused, Err(ApiError::NotFound(_))));
}

#[tokio::test]
async fn a_held_set_is_served_until_the_file_changes() {
    let fixture = fixture(25).await;
    let body = manifest_of(&fixture).await;
    assert_eq!(body["ready_tiles"], 25, "a set in the making is usable");
    assert!(body.get("bytes").is_none(), "nothing internal: {body}");
    let generation = body["generation"].as_str().expect("generation").to_owned();
    let mut file = fixture.file().await;
    let sheet = sheet_for_file(&fixture.state, &file, &generation, 0)
        .await
        .expect("sheet");
    assert_eq!(sheet.headers()[header::CONTENT_TYPE], "image/jpeg");
    assert_eq!(
        sheet.headers()[header::CACHE_CONTROL],
        "private, max-age=604800, immutable"
    );
    let bytes = to_bytes(sheet.into_body(), MAX_SHEET_BYTES).await;
    assert_eq!(&bytes.expect("body")[..], JPEG);
    file.mtime += 1;
    let refused = sheet_for_file(&fixture.state, &file, &generation, 0).await;
    assert!(
        matches!(refused, Err(ApiError::NotFound(_))),
        "the old picture is never shown for a replaced file"
    );
}

#[tokio::test]
async fn the_switch_hides_what_is_there() {
    let fixture = fixture(25).await;
    fixture
        .state
        .store
        .put_setting(keys::SCRUB_PREVIEWS, "0")
        .await
        .expect("off");
    let mut state = fixture.state.clone();
    state.applied = plurx_core::store::AppliedView::authority(Arc::clone(&state.store));
    assert!(!enabled(&state.applied).await);
    let file = fixture.file().await;
    let generation = crate::scrub_previews::generation(&file);
    assert_eq!(best_manifest(&state, &file).await.ready_tiles, 0);
    assert!(sheet_for_file(&state, &file, &generation, 0).await.is_err());
}

#[tokio::test]
async fn a_peer_route_wants_a_members_signature() {
    let fixture = fixture(25).await;
    let state = || State(fixture.state.clone());
    let refused = peer_manifest(state(), Path(7), HeaderMap::new()).await;
    assert_eq!(refused.err(), Some(StatusCode::UNAUTHORIZED));
    let refused = peer_make(state(), Path(7), HeaderMap::new()).await;
    assert_eq!(refused.err(), Some(StatusCode::UNAUTHORIZED));
    let generation = crate::scrub_previews::generation(&fixture.file().await);
    let refused = peer_sheet(state(), Path((7, generation, 0)), HeaderMap::new()).await;
    assert_eq!(refused.err(), Some(StatusCode::UNAUTHORIZED));
}

#[test]
fn a_learner_answers_exactly_the_two_peer_paths() {
    for path in [
        "/internal/media/scrub-previews/7",
        "/internal/media/scrub-previews/7/00112233aabbccdd/0",
    ] {
        assert!(peer_route_eligible(path), "{path}");
    }
    for path in [
        "/internal/media/scrub-previews/",
        "/internal/media/scrub-previews/0",
        "/internal/media/scrub-previews/x",
        "/internal/media/scrub-previews/7/00112233aabbccdd",
        "/internal/media/scrub-previews/7/make",
        "/internal/media/scrub-previews/7/../0",
        "/internal/media/scrub-previews/7/00112233aabbccdd/x",
        "/internal/media/scrub-previews/7/00112233aabbccdd/0/1",
    ] {
        assert!(!peer_route_eligible(path), "{path}");
    }
}

#[tokio::test]
async fn a_node_that_hangs_is_not_waited_for_once_another_answered() {
    let answers = futures_util::stream::iter([
        None,
        Some(("a".to_owned(), b"no".to_vec())),
        Some(("b".to_owned(), b"yes".to_vec())),
    ])
    .chain(futures_util::stream::pending());
    let read = |peer, body: Vec<u8>| (body == b"yes").then_some(peer);
    let found = tokio::time::timeout(Duration::from_secs(5), gather(answers, read, |_| true)).await;
    assert_eq!(found.expect("did not wait"), ["b"]);
}

#[tokio::test]
async fn a_node_makes_a_set_for_another_only_when_it_is_free_and_has_the_file() {
    let fixture = fixture(0).await;
    let base = crate::test_tempdir().expect("base");
    let mut file = fixture.file().await;
    file.path = base.path().join("film.mkv");
    file.mtime = 1;
    file.video_codec = Some("h264".into());
    assert_eq!(
        take(&fixture.state, &file).await,
        StatusCode::CONFLICT,
        "no file"
    );
    std::fs::write(&file.path, b"film").expect("film");
    let playing = fixture
        .state
        .transcode
        .admissions()
        .try_acquire(1, crate::admission::Priority::Live);
    assert_eq!(
        take(&fixture.state, &file).await,
        StatusCode::CONFLICT,
        "a viewer"
    );
    drop(playing);
    assert_eq!(take(&fixture.state, &file).await, StatusCode::ACCEPTED);
    file.id += 1;
    assert_eq!(
        take(&fixture.state, &file).await,
        StatusCode::CONFLICT,
        "one film"
    );
}

#[tokio::test]
async fn an_opened_film_goes_to_one_node_and_a_free_one_first() {
    async fn placed(growing: Growing, free: bool, taker: bool) -> (bool, Vec<Option<String>>) {
        let offers = std::sync::Mutex::new(Vec::new());
        let here = belongs_here(growing, async { free }, |only| {
            offers.lock().expect("offers").push(only);
            std::future::ready(taker)
        })
        .await;
        (here, offers.into_inner().expect("offers"))
    }
    let peer = || Growing::Peer("node-b".into());
    let asked = vec![Some("node-b".to_owned())];
    assert_eq!(placed(Growing::Here, false, true).await, (true, vec![]));
    assert_eq!(placed(peer(), true, true).await, (false, asked.clone()));
    assert_eq!(placed(peer(), true, false).await, (true, asked), "watched");
    assert_eq!(placed(Growing::Nowhere, true, true).await, (true, vec![]));
    assert_eq!(
        placed(Growing::Nowhere, false, true).await,
        (false, vec![None])
    );
    assert_eq!(
        placed(Growing::Nowhere, false, false).await,
        (true, vec![None]),
        "beside its viewers"
    );
}
