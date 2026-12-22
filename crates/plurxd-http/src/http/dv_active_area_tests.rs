//! The active-area route on a real SQLite store and router: each status, the
//! `ETag` and `304`, and the miss that enqueues one levels job however often
//! it is asked (`docs/clients/DV-LEVEL5-CAPTION-HINT.md` §4.1, §7 S2).
use super::*;
use axum::body::{to_bytes, Body};
use plurx_core::domain::{
    DolbyVisionFacts, ItemKind, LibraryKind, MediaFile, NewItem, NewLibrary, ProbeResult,
};
use plurx_core::scan::dv_active_area::{build, Frame, Level5, Picture, TimeBase};
use std::sync::Arc;
use tower::ServiceExt;

struct Fixture {
    state: AppState,
    db: std::path::PathBuf,
    token: String,
    item: i64,
    root: tempfile::TempDir,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.state.shutdown.cancel();
    }
}

async fn fixture() -> Fixture {
    let root = crate::test_tempdir().expect("active-area fixture");
    let directory = root.path().canonicalize().expect("canonical fixture root");
    let db = directory.join("store.db");
    let store = Arc::new(plurx_core::store::SqliteStore::open(&db).expect("SQLite schema"));
    let state = crate::test_state::new(
        "test".into(),
        store,
        crate::dirs::Dirs {
            artwork: directory.join("artwork"),
            transcode: directory.join("transcode"),
            cache: directory.join("cache"),
            subs: directory.join("subs"),
            runtime_cache: directory.join("runtime"),
            renditions: directory.join("renditions"),
        },
        "dv-active-area-node".into(),
        Default::default(),
        Default::default(),
        Arc::new(crate::logbuf::LogBuffer::new(64)),
    );
    let viewer = state
        .store
        .create_user("active-area-viewer", "unused", false)
        .await
        .expect("viewer");
    let token = "active-area-login".to_owned();
    state
        .store
        .create_token(&plurx_core::auth::hash_token(&token), viewer.id, None)
        .await
        .expect("login");
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Dolby Vision".into(),
            kind: LibraryKind::Movies,
            paths: vec![directory.clone()],
            anime: false,
        })
        .await
        .expect("library");
    let item = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Letterboxed".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    Fixture {
        state,
        db,
        token,
        item,
        root,
    }
}

fn dolby_vision() -> ProbeResult {
    ProbeResult {
        container: Some("mkv".into()),
        video_codec: Some("hevc".into()),
        dolby_vision: DolbyVisionFacts {
            profile: Some(8),
            rpu_present: Some(true),
            ..Default::default()
        },
        raw_json: Some(r#"{"streams":[{"index":0,"codec_type":"video"}]}"#.into()),
        ..Default::default()
    }
}

impl Fixture {
    async fn file(&self, name: &str, probe: ProbeResult) -> MediaFile {
        let path = self.root.path().join(name);
        let id = self
            .state
            .store
            .upsert_file(self.item, path.to_str().expect("path"), 4096, 1000, &probe)
            .await
            .expect("file");
        self.state
            .store
            .get_file(id)
            .await
            .expect("file read")
            .expect("file")
    }

    /// The row the levels publication writes, stamped with `size`/`mtime`.
    fn record(&self, file: i64, size: i64, mtime: i64, stored: &StoredOutcome) {
        rusqlite::Connection::open(&self.db)
            .expect("writer")
            .execute(
                "INSERT OR REPLACE INTO dv_active_area(file_id,source_size,source_mtime,parser,outcome,body)
                 VALUES(?1,?2,?3,?4,?5,?6)",
                rusqlite::params![
                    file,
                    size,
                    mtime,
                    plurx_core::scan::dv_levels::PARSER,
                    stored.outcome.as_str(),
                    stored.body
                ],
            )
            .expect("active-area row");
    }

    fn count(&self, sql: &str) -> i64 {
        rusqlite::Connection::open(&self.db)
            .expect("reader")
            .query_row(sql, [], |row| row.get(0))
            .expect("count")
    }

    fn levels_jobs(&self) -> i64 {
        self.count("SELECT COUNT(*) FROM background_jobs WHERE kind='dv_levels_scan'")
    }

    async fn get(
        &self,
        id: i64,
        if_none_match: Option<&str>,
        token: bool,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut request =
            axum::http::Request::builder().uri(format!("/api/v1/files/{id}/dv/active-area.json"));
        if token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {}", self.token));
        }
        if let Some(tag) = if_none_match {
            request = request.header(header::IF_NONE_MATCH, tag);
        }
        let response = super::super::router(self.state.clone())
            .oneshot(request.body(Body::empty()).expect("request"))
            .await
            .expect("response");
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, 4 * 1024 * 1024).await.expect("bounded body");
        (parts.status, parts.headers, bytes.to_vec())
    }
}

/// A 90 kHz MPEG-TS-style timeline: the container starts at 10 s and the
/// video half a second later; a letterboxed run, then a run without a bar.
fn letterboxed() -> StoredOutcome {
    let pictures: Vec<Picture> = (0..6)
        .map(|index| Picture {
            pts: 945_000 + index * 3754,
            duration: 3754,
            level5: if index < 3 {
                Level5::Area([0, 260, 0, 260])
            } else {
                Level5::Zero
            },
        })
        .collect();
    StoredOutcome::of(
        &build(
            Frame {
                width: 3840,
                height: 2160,
            },
            TimeBase {
                num: 1,
                den: 90_000,
            },
            10_000_000,
            &pictures,
        )
        .expect("timeline"),
    )
}

fn json(bytes: &[u8]) -> serde_json::Value {
    serde_json::from_slice(bytes).expect("JSON body")
}

#[tokio::test]
async fn dv_active_area_timeline_is_served_with_its_generation_and_answers_304() {
    let fixture = fixture().await;
    let file = fixture.file("film.mkv", dolby_vision()).await;
    let stored = letterboxed();
    fixture.record(file.id, file.size, file.mtime, &stored);
    let served = dv_active_area::serve(stored.body.as_deref().expect("body")).expect("served");

    let (status, headers, body) = fixture.get(file.id, None, true).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(headers[header::CACHE_CONTROL], "private, no-cache");
    let etag = format!("\"{}\"", served.generation);
    assert_eq!(headers[header::ETAG], etag.as_str());
    let document = json(&body);
    assert_eq!(
        document,
        serde_json::to_value(&served).expect("served JSON")
    );
    assert_eq!(document["format"], "dv-active-area-v1");
    assert_eq!(document["generation"], served.generation);
    assert_eq!(
        document["time_base"],
        serde_json::json!({"num": 1, "den": 90000})
    );
    // Raw PTS minus the 10 s container start: the video's own half second.
    assert_eq!(document["runs"][0]["start"], 45_000);
    assert_eq!(document["runs"][1]["end"], 45_000 + 6 * 3754);
    assert_eq!(document["runs"][1]["area"]["bottom"], 0.0);
    assert!(document.get("origin_us").is_none());

    for tag in [
        etag.clone(),
        format!("W/{etag}"),
        format!("\"other\", {etag}"),
    ] {
        let (status, headers, body) = fixture.get(file.id, Some(&tag), true).await;
        assert_eq!(status, StatusCode::NOT_MODIFIED, "{tag}");
        assert_eq!(headers[header::ETAG], etag.as_str(), "{tag}");
        assert!(body.is_empty(), "{tag}");
    }
    let (status, _, _) = fixture.get(file.id, Some("\"stale\""), true).await;
    assert_eq!(status, StatusCode::OK);

    // A new generation of the same file changes the ETag.
    let mut later = letterboxed();
    later.body = Some(
        later
            .body
            .expect("body")
            .replace("\"malformed\":0", "\"malformed\":1"),
    );
    fixture.record(file.id, file.size, file.mtime, &later);
    let (status, headers, _) = fixture.get(file.id, Some(&etag), true).await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(headers[header::ETAG], etag.as_str());

    let (status, _, _) = fixture.get(file.id, None, false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, body) = fixture.get(file.id + 1000, None, true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        json(&body).get("code").is_none(),
        "an unknown file is codeless"
    );
    assert_eq!(fixture.levels_jobs(), 0, "a hit enqueues nothing");
}

#[tokio::test]
async fn dv_active_area_negative_outcomes_are_stable_typed_404s() {
    let fixture = fixture().await;
    let file = fixture.file("film.mkv", dolby_vision()).await;
    for kind in [
        StoredKind::NoActiveArea,
        StoredKind::Unreadable,
        StoredKind::TooVariable,
        StoredKind::Refused,
    ] {
        fixture.record(
            file.id,
            file.size,
            file.mtime,
            &StoredOutcome {
                outcome: kind,
                body: None,
            },
        );
        for _ in 0..2 {
            let (status, headers, body) = fixture.get(file.id, Some("*"), true).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{kind:?}");
            assert_eq!(json(&body)["code"], kind.as_str(), "{kind:?}");
            assert!(headers.get(header::ETAG).is_none(), "{kind:?}");
        }
    }
    // A source the levels pass never reads is `no_active_area` with no row.
    let plain = fixture
        .file(
            "plain.mkv",
            ProbeResult {
                video_codec: Some("h264".into()),
                raw_json: Some(r#"{"streams":[]}"#.into()),
                ..Default::default()
            },
        )
        .await;
    let (status, _, body) = fixture.get(plain.id, None, true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json(&body)["code"], "no_active_area");
    // One whose probe has not run yet is not known either way.
    // No probe document: a placeholder row, as a scan leaves it.
    let unprobed = fixture
        .file(
            "unprobed.mkv",
            ProbeResult {
                container: Some("mkv".into()),
                ..Default::default()
            },
        )
        .await;
    assert!(!unprobed.probed);
    let (status, _, body) = fixture.get(unprobed.id, None, true).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(json(&body), serde_json::json!({"state": "preparing"}));
    assert_eq!(
        fixture.levels_jobs(),
        0,
        "no negative answer enqueues a read"
    );
}

#[tokio::test]
async fn dv_active_area_miss_enqueues_one_levels_job_and_answers_202() {
    let fixture = fixture().await;
    let file = fixture.file("film.mkv", dolby_vision()).await;
    let (status, headers, body) = fixture.get(file.id, Some("*"), true).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
    assert_eq!(json(&body), serde_json::json!({"state": "preparing"}));
    assert_eq!(fixture.levels_jobs(), 1);
    let key = plurx_core::scan::dv_levels::job_key(file.id, file.size, file.mtime);
    let job = fixture
        .state
        .store
        .active_dv_levels_job(&key)
        .await
        .expect("lookup")
        .expect("the miss enqueued the levels job under its dedupe key");

    let waiters = format!(
        "SELECT COUNT(*) FROM background_job_waiters WHERE job_id='{}'",
        job.id
    );
    let joined = fixture.count(&waiters);
    // Asking again, one after another and all at once, finds that job.
    for _ in 0..3 {
        assert_eq!(
            fixture.get(file.id, None, true).await.0,
            StatusCode::ACCEPTED
        );
    }
    let (a, b, c, d) = tokio::join!(
        fixture.get(file.id, None, true),
        fixture.get(file.id, None, true),
        fixture.get(file.id, None, true),
        fixture.get(file.id, None, true),
    );
    for (status, _, _) in [a, b, c, d] {
        assert_eq!(status, StatusCode::ACCEPTED);
    }
    assert_eq!(fixture.levels_jobs(), 1, "requests cannot pile up jobs");
    assert_eq!(
        fixture.count(&waiters),
        joined,
        "a repeated request finds the active job before enqueueing"
    );

    // A row from an earlier size or mtime is still a miss.
    fixture.record(file.id, file.size + 1, file.mtime, &letterboxed());
    assert_eq!(
        fixture.get(file.id, None, true).await.0,
        StatusCode::ACCEPTED
    );
    assert_eq!(fixture.levels_jobs(), 1);

    // Once the outcome for this source lands, it is served.
    fixture.record(file.id, file.size, file.mtime, &letterboxed());
    assert_eq!(fixture.get(file.id, None, true).await.0, StatusCode::OK);
}

#[tokio::test]
async fn dv_active_area_miss_answers_202_when_the_levels_enqueue_fails() {
    let fixture = fixture().await;
    let file = fixture.file("film.mkv", dolby_vision()).await;
    // The queue is gone: the lookup and the enqueue both fail in the store.
    rusqlite::Connection::open(&fixture.db)
        .expect("writer")
        .execute_batch("PRAGMA foreign_keys=OFF; DROP TABLE background_jobs;")
        .expect("drop the queue");
    let (status, headers, body) = fixture.get(file.id, None, true).await;
    assert_eq!(
        status,
        StatusCode::ACCEPTED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
    assert_eq!(json(&body), serde_json::json!({"state": "preparing"}));
    // The durable outcome is still served once it lands.
    fixture.record(file.id, file.size, file.mtime, &letterboxed());
    assert_eq!(fixture.get(file.id, None, true).await.0, StatusCode::OK);
}
