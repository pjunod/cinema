//! The audio-window route on a real store and router: authorization, input
//! bounds, and one decode of a real file.
use super::*;
use axum::body::{to_bytes, Body};
use axum::http::StatusCode;
use plurx_core::domain::{AudioStream, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
use std::sync::Arc;
use std::time::Duration;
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

/// A second request by the same viewer for the same file waits its turn.
#[tokio::test]
async fn audio_window_decodes_one_at_a_time_for_a_viewer_and_file() {
    let fixture = fixture().await;
    let user = fixture
        .state
        .store
        .get_user_by_username("viewer")
        .await
        .expect("store")
        .expect("viewer");
    let held = flight(user.id, fixture.file).lock_owned().await;
    let request = fixture.get(fixture.url("audio=0&from_ms=0&duration_ms=100"), true);
    tokio::pin!(request);
    assert!(
        tokio::time::timeout(Duration::from_secs(2), &mut request)
            .await
            .is_err(),
        "the second decode started beside the first"
    );
    // Another viewer of the same file is not held behind this one.
    assert!(flight(user.id + 1, fixture.file).try_lock().is_ok());
    drop(held);
    let (status, ..) = request.await;
    assert_eq!(status, StatusCode::OK);
}

/// A client that goes away has its decoder killed and reaped, and only then
/// are the thread and the turn handed back.
#[cfg(unix)]
#[tokio::test]
async fn a_dropped_audio_window_request_stops_its_decoder() {
    use std::io::Write as _;
    let fixture = fixture().await;
    let admissions = fixture.state.transcode.admissions();
    let cpu = plurxd_admission::request_helpers::admit_foreground_helper(
        &admissions,
        4,
        tokio::time::Instant::now() + Duration::from_secs(5),
    )
    .await
    .expect("one thread");
    let turn = flight(-1, -1).lock_owned().await;
    // A source that never delivers, so the decoder cannot finish by itself.
    let (reader, mut writer) = std::io::pipe().expect("pipe");
    let window = AudioWindow {
        audio_index: 0,
        from_ms: 0,
        duration_ms: 1_000,
    };
    let decoding = decode_for_viewer(
        crate::ffmpeg::ffmpeg_bin(),
        Box::new(std::fs::File::from(std::os::fd::OwnedFd::from(reader))),
        "pipe".into(),
        window,
        cpu,
        turn,
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(1), decoding)
            .await
            .is_err(),
        "the decoder is still waiting for its source"
    );
    let released = async {
        while admissions.snapshot().software_used > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        flight(-1, -1).lock_owned().await
    };
    tokio::time::timeout(Duration::from_secs(5), released)
        .await
        .expect("thread and turn returned");
    let error = writer.write_all(&[0]).expect_err("no reader is left");
    assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
}

/// MPEG-TS starting at 7 s with sound from its first second: the window is
/// timed from the container's start, as the player and stored subtitles are.
#[tokio::test]
async fn audio_window_counts_from_a_late_container_start() {
    let root = crate::test_tempdir().expect("late-start fixture");
    let path = root.path().join("late.ts");
    let made = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i"])
        .arg("aevalsrc=if(gte(t\\,1)\\,0.5*sin(2*PI*440*t)\\,0):s=48000:d=3")
        .args(["-c:a", "aac", "-output_ts_offset", "7", "-muxdelay", "0"])
        .arg(&path)
        .status()
        .expect("ffmpeg");
    assert!(made.success());
    let source = std::fs::File::open(&path).expect("source");
    let body = plurxd_media_core::audio_window::decode(
        &crate::ffmpeg::ffmpeg_bin(),
        &source,
        &path,
        AudioWindow {
            audio_index: 0,
            from_ms: 500,
            duration_ms: 1_000,
        },
    )
    .await
    .expect("window");
    let onset = body[44..]
        .chunks_exact(2)
        .position(|pair| i16::from_le_bytes([pair[0], pair[1]]).unsigned_abs() > 2_000)
        .expect("tone");
    // Film time 1 s is 500 ms into this window: sample 8000, within an AAC frame.
    assert!((7_500..8_800).contains(&onset), "onset at sample {onset}");
}
