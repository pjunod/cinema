//! A resumed (seeked) growing copy on the real Source: where its range sits
//! on the film's timeline, and what its Start waits for.
use super::*;
use serde_json::json;
use std::time::{Duration, Instant};

/// What one resumed Start of the range fixture produced, read once its copy
/// finished. The fixture is a 4 s title with a keyframe every second.
#[derive(Debug)]
struct Resumed {
    /// `media_origin_ms` as the Start response declared it.
    declared_origin_ms: i64,
    /// The origin the range itself holds.
    range_origin_ms: i64,
    /// The first served sample's decode time on its own track's clock.
    first_decode_ms: i64,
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
async fn resumed(start_seconds: f64) -> Result<Resumed, String> {
    let mut fixture = real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None).await;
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
            .growing_backing()
            .expect("growing copy")
            .production
            .clone();
        tokio::time::timeout(Duration::from_secs(30), async {
            while !production.files.lock().await.complete() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the fixture copy finishes");
        let (range_origin_ms, produced_ms) = {
            let files = production.files.lock().await;
            (
                files.media_origin_ms().expect("an origin"),
                (files
                    .segments()
                    .iter()
                    .map(|segment| segment.seconds)
                    .sum::<f64>()
                    * 1000.0)
                    .round() as i64,
            )
        };
        // The first sample a player is served: its decode time is where the
        // playlist's own clock begins.
        let (playlist, text) =
            actual_range_resource(address, &operation, &fixture, &recipe, "index.m3u8").await;
        let text = String::from_utf8(text.to_vec()).expect("playlist text");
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
        let video = init.video().expect("video track");
        // Truncated, as the origin's own projection is.
        let first_decode_ms = i64::try_from(
            u128::from(
                fragment
                    .track(video.id)
                    .expect("video fragment")
                    .base_decode_time,
            ) * 1000
                / u128::from(video.timescale),
        )
        .expect("a decode time in range");
        let duration_ms = start.duration_ms.expect("fixture duration");
        Ok(Resumed {
            declared_origin_ms: start.media_origin_ms.expect("signed bounded origin"),
            range_origin_ms,
            first_decode_ms,
            produced_ms,
            produced_end_ms: production.produced_end_for_test().expect("a produced end"),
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
    let resumed = resumed(1.5).await.expect("a resume the title contains");
    let mut wrong = Vec::new();
    // The landing is the keyframe at or before the resume, never the head.
    // A reordered stream's first decode time leads its picture by its frame
    // delay, here under 200 ms.
    let landing = 800..=1_000;
    if !landing.contains(&resumed.range_origin_ms) {
        wrong.push("the range's origin is not its landing");
    }
    if resumed.declared_origin_ms != resumed.range_origin_ms {
        wrong.push("Start declared another origin than the range holds");
    }
    // A player puts the first served fragment's earliest decode time at its
    // own zero, so that is the film time the origin must name. The fixture's
    // container starts at zero, its copy keeps the source's clock and carries
    // video alone, so that decode time is the film time itself.
    if resumed.declared_origin_ms != resumed.first_decode_ms {
        wrong.push("the origin is not the first served fragment's decode time");
    }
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
    let resumed = resumed(2.5).await.expect("a resume the title contains");
    assert!(
        (1_800..=2_000).contains(&resumed.range_origin_ms)
            && resumed.declared_origin_ms == resumed.first_decode_ms,
        "{resumed:?}"
    );
}
