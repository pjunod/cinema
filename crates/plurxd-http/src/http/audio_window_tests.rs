//! The audio-window route on a real store and router: authorization, input
//! bounds, and one decode of a real file.
use super::*;
use axum::body::{to_bytes, Body};
use axum::http::StatusCode;
use plurx_core::domain::{AudioStream, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
use std::sync::Arc;
use tower::ServiceExt;

struct Fixture {
    state: AppState,
    token: String,
    file: i64,
    _root: tempfile::TempDir,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.state.shutdown.cancel();
    }
}

/// Two seconds of a 440 Hz tone, cataloged as a three-second file.
async fn fixture() -> Fixture {
    let root = crate::test_tempdir().expect("audio-window fixture");
    let directory = root.path().canonicalize().expect("canonical fixture root");
    let path = directory.join("tone.wav");
    let made = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i"])
        .arg("sine=frequency=440:sample_rate=48000:duration=2")
        .arg(&path)
        .status()
        .expect("ffmpeg");
    assert!(made.success());
    let store = Arc::new(
        plurx_core::store::SqliteStore::open(&directory.join("store.db")).expect("SQLite schema"),
    );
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
        "test-node".into(),
        Default::default(),
        Default::default(),
        Arc::new(crate::logbuf::LogBuffer::new(64)),
    );
    let user = state
        .store
        .create_user("viewer", "unused-password-hash", false)
        .await
        .expect("viewer");
    let token = "audio-window-login".to_owned();
    state
        .store
        .create_token(&plurx_core::auth::hash_token(&token), user.id, None)
        .await
        .expect("token row");
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Films".into(),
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
            title: "Tone".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let metadata = std::fs::metadata(&path).expect("tone metadata");
    let modified = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("epoch")
        .as_secs();
    let file = state
        .store
        .upsert_file(
            item,
            path.to_str().expect("path"),
            i64::try_from(metadata.len()).expect("size"),
            i64::try_from(modified).expect("mtime"),
            &ProbeResult {
                container: Some("wav".into()),
                duration_ms: Some(3_000),
                audio_streams: vec![AudioStream {
                    index: 0,
                    codec: "pcm_s16le".into(),
                    ..Default::default()
                }],
                raw_json: Some(r#"{"streams":[{"index":0,"codec_type":"audio"}]}"#.into()),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    Fixture {
        state,
        token,
        file,
        _root: root,
    }
}

impl Fixture {
    async fn get(&self, path: String, token: bool) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let mut request = axum::http::Request::builder().uri(path);
        if token {
            request = request.header("authorization", format!("Bearer {}", self.token));
        }
        let response = crate::http::router(self.state.clone())
            .oneshot(request.body(Body::empty()).expect("request"))
            .await
            .expect("response");
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, 4 * 1024 * 1024).await.expect("body");
        (parts.status, parts.headers, bytes.to_vec())
    }

    fn url(&self, query: &str) -> String {
        format!("/api/v1/files/{}/audio-window?{query}", self.file)
    }
}

#[tokio::test]
async fn audio_window_needs_a_signed_in_viewer_and_bounded_input() {
    let fixture = fixture().await;
    let (status, ..) = fixture.get(fixture.url("audio=0&from_ms=0"), false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    for query in [
        "from_ms=0",
        "audio=0",
        "audio=1&from_ms=0",
        "audio=0&from_ms=-1",
        "audio=0&from_ms=3000",
        "audio=0&from_ms=0&duration_ms=0",
        "audio=0&from_ms=0&duration_ms=60001",
    ] {
        let (status, ..) = fixture.get(fixture.url(query), true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
    }
    let missing = "/api/v1/files/999999/audio-window?audio=0&from_ms=0".to_owned();
    let (status, ..) = fixture.get(missing, true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn audio_window_is_sample_exact_mono_wav_on_the_film_clock() {
    let fixture = fixture().await;
    let (status, headers, body) = fixture
        .get(fixture.url("audio=0&from_ms=500&duration_ms=1000"), true)
        .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers[header::CONTENT_TYPE], "audio/wav");
    assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
    assert_eq!(&body[..4], b"RIFF");
    assert_eq!(&body[22..24], &1u16.to_le_bytes());
    assert_eq!(&body[24..28], &16_000u32.to_le_bytes());
    assert_eq!(body.len(), 44 + 16_000 * 2);
    assert!(
        body[44..].iter().any(|byte| *byte != 0),
        "the tone survives"
    );
    // Past the soundtrack's end the window is short, never padded or retimed.
    let (status, _, body) = fixture.get(fixture.url("audio=0&from_ms=1500"), true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.len(), 44 + 8_000 * 2);
}
