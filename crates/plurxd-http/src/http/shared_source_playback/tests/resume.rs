//! A resumed (seeked) growing copy on the real Source: where its range sits
//! on the film's timeline, and what its Start waits for.
use super::*;
use serde_json::json;
use std::time::{Duration, Instant};

/// What one Start of a range fixture produced, read once its copy finished.
/// The generated fixtures are 4 s titles with a keyframe every second; the
/// `closed-gop` one is 12 s with a keyframe every 1.75 s.
#[derive(Debug)]
struct Resumed {
    /// `media_origin_ms` as the Start response declared it.
    declared_origin_ms: i64,
    /// The origin the range itself holds.
    range_origin_ms: i64,
    /// The first served fragment's earliest decode time over its tracks, in
    /// the playlist that carries the picture: hls.js's zero.
    first_decode_ms: i64,
    /// The first served picture's presentation time on the same clock:
    /// AVPlayer's and Media3's zero.
    first_picture_ms: i64,
    /// The film time of the title's keyframe the Start lands on, read from
    /// the title itself.
    landing_ms: i64,
    /// The media playlist's `#PLURX-PICTURE-LEAD-MS`, zero without one.
    lead_ms: i64,
    /// The committed segments' durations, summed.
    produced_ms: i64,
    /// The produced end the read bank and the stall judgement read.
    produced_end_ms: i64,
    /// Whether a request for the title's last half second is eligible once
    /// the copy has finished.
    tail: Result<i64, String>,
    duration_ms: i64,
}

/// Start the range fixture at `start_seconds` as a receiver does, wait for
/// its copy to finish, and read where the range sits. `Err` is a refused
/// Start, with its status and body.
async fn resumed(mode: SourceFixtureMode, start_seconds: f64) -> Result<Resumed, String> {
    let mut fixture = real_source_start_fixture_with(mode, None).await;
    fixture.keep_fixture_membership_stable().await;
    let mut recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    recipe["session"]["start"] = json!(start_seconds);
    fixture.request = serde_json::to_vec(&recipe).expect("resumed recipe");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let address = listener.local_addr().expect("address");
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(crate::serve_http(
        listener,
        crate::http::sharing::peer_router((*fixture.state).clone()),
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let sessions = format!(
        "http://{address}/sharing/v1/items/{}/files/{}/sessions",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    let response = actual_resource_request(
        address,
        true,
        &sessions,
        fixture.headers.clone(),
        fixture.request.clone(),
    )
    .await;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("Start envelope");
    let observed = async {
        if status != StatusCode::OK {
            return Err(format!(
                "a Start at {start_seconds} s was refused: {status} {}",
                String::from_utf8_lossy(&bytes)
            ));
        }
        let decoded = crate::http::decode_source_start_response(&bytes, &fixture.reference)
            .expect("strict Source envelope");
        let start = decoded.response();
        let request = recipe["session"]["request_id"]
            .as_str()
            .expect("request")
            .to_owned();
        let operation = format!("{sessions}/{request}");
        recipe["incarnation_id"] = json!(decoded.incarnation_id());
        recipe["session_id"] = json!(start.session_id);
        recipe["control_epoch"] = json!(start.control.as_ref().expect("control").control_epoch);
        recipe["resource"] = json!(start
            .playlist_url
            .strip_prefix(&format!("/api/v1/hls/{}/", start.session_id))
            .expect("session playlist"));
        let production = live_source_owner(&fixture)
            .await
            .actor
            .growing_fixture()
            .expect("growing copy")
            .production();
        tokio::time::timeout(Duration::from_secs(30), async {
            while !production.complete().await {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the fixture copy finishes");
        let (range_origin_ms, produced_ms) = {
            let (origin, produced) = production.origin_and_produced_ms().await;
            (origin.expect("an origin"), produced)
        };
        // The playlist that carries the picture: a split session's is its
        // master's video rendition.
        let (mut playlist, text) = {
            let uri = recipe["resource"].as_str().expect("playlist").to_owned();
            actual_range_resource(address, &operation, &fixture, &recipe, &uri).await
        };
        let mut text = String::from_utf8(text.to_vec()).expect("playlist text");
        if text.contains("#EXT-X-STREAM-INF") {
            let uri = text
                .lines()
                .find(|line| line.starts_with("video/"))
                .expect("the split master's video rendition")
                .to_owned();
            let (child, bytes) =
                actual_range_resource(address, &operation, &fixture, &playlist, &uri).await;
            playlist = child;
            text = String::from_utf8(bytes.to_vec()).expect("child playlist text");
        }
        let map = text
            .lines()
            .find_map(|line| line.strip_prefix("#EXT-X-MAP:URI=\""))
            .and_then(|rest| rest.split('"').next())
            .expect("the playlist names its initialization segment");
        let first = text
            .lines()
            .skip_while(|line| !line.starts_with("#EXTINF"))
            .nth(1)
            .expect("the playlist names a first segment");
        // As the web player reads it (`hlsPictureLeadMs`).
        let lead_ms = text
            .lines()
            .find_map(|line| line.strip_prefix("#PLURX-PICTURE-LEAD-MS:"))
            .map_or(0, |lead| lead.parse().expect("a whole lead"));
        let mut reader = plurx_core::fmp4::FragmentReader::new();
        for uri in [map, first] {
            let (_, bytes) =
                actual_range_resource(address, &operation, &fixture, &playlist, uri).await;
            reader.push(&bytes);
        }
        let Some(plurx_core::fmp4::Unit::Init(init)) = reader.next_unit().expect("served init")
        else {
            panic!("the range begins with an initialization segment");
        };
        let Some(plurx_core::fmp4::Unit::Fragment(fragment)) =
            reader.next_unit().expect("served segment")
        else {
            panic!("the first segment is a fragment");
        };
        // Truncated, as the origin's own projection is.
        let ms = |ticks: i128, timescale: u32| {
            i64::try_from(ticks * 1000 / i128::from(timescale)).expect("a time in range")
        };
        let first_decode_ms = fragment
            .tracks
            .iter()
            .filter(|track| track.samples().next().is_some())
            .map(|track| {
                let timescale = init.track(track.track_id).expect("track").timescale;
                ms(i128::from(track.base_decode_time), timescale)
            })
            .min()
            .expect("a sample in the first fragment");
        let video = init.video().expect("video track");
        let picture = fragment.track(video.id).expect("video fragment");
        let first_picture_ms = ms(
            i128::from(picture.base_decode_time)
                + i128::from(picture.samples().next().expect("a picture").cto),
            video.timescale,
        );
        let landing_ms = landing_film_ms(&fixture, start_seconds).await;
        let duration_ms = start.duration_ms.expect("fixture duration");
        Ok(Resumed {
            declared_origin_ms: start.media_origin_ms.expect("signed bounded origin"),
            range_origin_ms,
            first_decode_ms,
            first_picture_ms,
            landing_ms,
            lead_ms,
            produced_ms,
            produced_end_ms: production.produced_end().expect("a produced end"),
            tail: production
                .wait_eligible(
                    duration_ms - 500,
                    16_000,
                    Instant::now() + Duration::from_secs(5),
                )
                .await,
            duration_ms,
        })
    }
    .await;
    let _ = stop.send(());
    let _ = server.await;
    fixture.shutdown().await;
    observed
}

/// The film time of the last keyframe at or before `start_seconds`, as
/// ffprobe shows it in the title, from the container's format start.
async fn landing_film_ms(fixture: &RealSourceStartFixture, start_seconds: f64) -> i64 {
    let file = fixture
        .state
        .store
        .get_file(1)
        .await
        .expect("stored file")
        .expect("the shared file");
    let probe = tokio::process::Command::new(crate::ffmpeg::ffprobe_bin())
        .args(["-v", "error", "-select_streams", "v:0"])
        .args(["-skip_frame", "nokey"])
        .args(["-show_entries", "frame=pts_time:format=start_time"])
        .args(["-of", "json"])
        .arg(&file.path)
        .output()
        .await
        .expect("actual FFprobe");
    assert!(probe.status.success());
    let probe: Value = serde_json::from_slice(&probe.stdout).expect("probe JSON");
    let seconds = |value: &Value| -> f64 {
        value
            .as_str()
            .expect("a time")
            .parse()
            .expect("numeric time")
    };
    let zero = seconds(&probe["format"]["start_time"]);
    let landing = probe["frames"]
        .as_array()
        .expect("keyframes")
        .iter()
        .map(|frame| seconds(&frame["pts_time"]) - zero)
        .filter(|film| *film <= start_seconds + 0.001)
        .fold(f64::NEG_INFINITY, f64::max);
    (landing * 1000.0).round() as i64
}

/// What every player needs of a Start: the first picture's film time where
/// AVPlayer and Media3 put zero, and the comment that takes hls.js, whose
/// zero is the media's earliest decode time, to the same film time. Whole
/// milliseconds are cut and rounded separately, hence the 1 ms.
fn players_agree(resumed: &Resumed) -> Vec<&'static str> {
    let mut wrong = Vec::new();
    let near = |a: i64, b: i64| (a - b).abs() <= 1;
    if !near(resumed.declared_origin_ms, resumed.landing_ms) {
        wrong.push("AVPlayer and Media3 place their zero at another film time than its picture's");
    }
    let hlsjs_origin_ms = resumed.declared_origin_ms - resumed.lead_ms;
    let picture_at_ms = resumed.first_picture_ms - resumed.first_decode_ms;
    if !near(hlsjs_origin_ms + picture_at_ms, resumed.landing_ms) {
        wrong.push("hls.js shows the first picture at another film time than its own");
    }
    wrong
}

/// A B-frame title's first picture is shown after the media's earliest
/// decode time. Each Start names that picture's film time, and the playlist
/// carries what hls.js needs to reach it: resumed, from the title's head, and
/// with sound in its own rendition, where hls.js takes its zero from the
/// video rendition alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_a_start_names_its_first_picture_to_every_player() {
    let mut wrong = Vec::new();
    for (mode, start) in [
        (SourceFixtureMode::RangeBFrameCopy, 4.0),
        (SourceFixtureMode::RangeBFrameCopy, 0.0),
        (SourceFixtureMode::RangeSplitCopy, 2.5),
    ] {
        let resumed = Box::pin(resumed(mode, start))
            .await
            .unwrap_or_else(|error| panic!("{mode:?} at {start}: {error}"));
        assert!(
            resumed.first_picture_ms > resumed.first_decode_ms,
            "the fixture reorders its pictures: {resumed:?}"
        );
        // Sound kept from before the picture begins the range. In a muxed
        // playlist it is hls.js's zero too; in a split one the video is.
        let range_lead_ms = resumed.landing_ms - resumed.range_origin_ms;
        if matches!(mode, SourceFixtureMode::RangeSplitCopy) {
            assert!(
                resumed.first_picture_ms - resumed.first_decode_ms + 1 < range_lead_ms,
                "the split fixture's sound begins before its video: {resumed:?}"
            );
        }
        let mut found = players_agree(&resumed);
        if resumed.lead_ms == 0 {
            found.push("the playlist does not name the picture lead");
        }
        if !found.is_empty() {
            wrong.push(format!("{mode:?} at {start}: {found:?}: {resumed:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The Avatar resume of 2026-11-28 (Start at 17.897 s, segments logged from
/// `media_start_ms=0`): a copy that seeks to its resume point produces from
/// its landing keyframe, so the range's origin is that landing on the film's
/// timeline and its produced end is the landing plus what was produced.
/// Measured from the title's head instead, the produced end falls short of
/// the film by the landing, and a request inside the produced range is
/// refused as past the end.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_a_resumed_copy_measures_its_range_from_its_landing() {
    // The keyframe at 1 s is the landing; three seconds of media follow it.
    let resumed = resumed(SourceFixtureMode::RangeCopy, 1.5)
        .await
        .expect("a resume the title contains");
    let mut wrong = Vec::new();
    // The landing is the keyframe at or before the resume, never the head.
    // A reordered stream's first decode time leads its picture by its frame
    // delay, here under 200 ms.
    let landing = 800..=1_000;
    if !landing.contains(&resumed.range_origin_ms) {
        wrong.push("the range's origin is not its landing");
    }
    // The range measures production from its earliest decode time. The
    // fixture's container starts at zero, its copy keeps the source's clock
    // and carries video alone, so that decode time is the film time itself.
    if resumed.range_origin_ms != resumed.first_decode_ms {
        wrong.push("the range's origin is not the first served fragment's decode time");
    }
    // Start names the first picture instead: a native player's zero.
    wrong.extend(players_agree(&resumed));
    // Everything after the landing was produced, so the range ends where
    // the film does.
    let film_end = resumed.duration_ms - 200..=resumed.duration_ms;
    if !film_end.contains(&(resumed.range_origin_ms + resumed.produced_ms)) {
        wrong.push("origin plus produced media is not the film's end");
    }
    if !film_end.contains(&resumed.produced_end_ms) {
        wrong.push("the read bank's produced end is not the film's end");
    }
    if resumed.tail.is_err() {
        wrong.push("a request for the last half second is not eligible");
    }
    assert!(wrong.is_empty(), "{wrong:?}: {resumed:?}");
}

/// A resume past the middle of the title: less media follows the landing
/// than precedes it. Start must answer, as it does for the same title from
/// its head; measured from the head, the finished copy "ends" before the
/// resume point and the Start is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_a_resume_past_the_titles_middle_starts() {
    // The keyframe at 2 s is the landing; two seconds of media follow it.
    let resumed = resumed(SourceFixtureMode::RangeCopy, 2.5)
        .await
        .expect("a resume the title contains");
    assert!(
        (1_800..=2_000).contains(&resumed.range_origin_ms)
            && resumed.range_origin_ms == resumed.first_decode_ms
            && players_agree(&resumed).is_empty(),
        "{resumed:?}"
    );
}
