//! Native captions on a resumed (seeked) shared copy: where a player shows
//! them, computed exactly as the player does from what the Source serves.
use super::*;
use serde_json::json;

/// hls.js 1.6.19's WebVTT placement (the vendored `hls.min.js`, `parseWebVTT`):
/// a cue is shown at its own time plus the map's `MPEGTS` (90 kHz, in the
/// video's clock) minus the stream's `initPTS` (the first fragment's earliest
/// decode time) minus the map's `LOCAL`, and a cue that ends at or before
/// zero is dropped. Like hls.js it works in floating seconds, with `initPTS`
/// as 90 kHz ticks. Returns each kept cue as (start, end) in player
/// milliseconds.
fn player_cues(vtt: &str, init_pts_seconds: f64) -> Vec<(i64, i64)> {
    let mut mpegts = 0.0;
    let mut local = 0.0;
    let mut cues = Vec::new();
    for line in vtt.lines() {
        if let Some(map) = line.strip_prefix("X-TIMESTAMP-MAP=") {
            for part in map.split(',') {
                if let Some(ticks) = part.strip_prefix("MPEGTS:") {
                    mpegts = ticks.parse::<f64>().expect("MPEGTS ticks") / 90_000.0;
                } else if let Some(time) = part.strip_prefix("LOCAL:") {
                    local = vtt_ms(time) as f64 / 1000.0;
                }
            }
        } else if let Some((start, end)) = line.split_once(" --> ") {
            let end = end.split_whitespace().next().expect("cue end");
            let shift = mpegts - init_pts_seconds - local;
            let start = vtt_ms(start) as f64 / 1000.0 + shift;
            let end = vtt_ms(end) as f64 / 1000.0 + shift;
            if end > 0.0 {
                cues.push((
                    (start.max(0.0) * 1000.0).round() as i64,
                    (end * 1000.0).round() as i64,
                ));
            }
        }
    }
    cues
}

fn vtt_ms(text: &str) -> i64 {
    let parts: Vec<&str> = text.trim().split(':').collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [hours, minutes, seconds] => (hours.parse::<i64>().expect("hours"), *minutes, *seconds),
        [minutes, seconds] => (0, *minutes, *seconds),
        _ => panic!("a WebVTT time: {text}"),
    };
    let (whole, millis) = seconds.split_once('.').expect("WebVTT milliseconds");
    ((hours * 60 + minutes.parse::<i64>().expect("minutes")) * 60
        + whole.parse::<i64>().expect("seconds"))
        * 1000
        + millis.parse::<i64>().expect("millis")
}

/// The first URI a playlist names after a line starting with `tag`, or its
/// first segment when `tag` is empty.
fn uri_after(playlist: &str, tag: &str) -> String {
    if let Some(uri) = playlist
        .lines()
        .filter(|line| !tag.is_empty() && line.starts_with(tag))
        .find_map(|line| line.split("URI=\"").nth(1)?.split('"').next())
    {
        return uri.to_owned();
    }
    playlist
        .lines()
        .skip_while(|line| !tag.is_empty() && !line.starts_with(tag))
        .skip(usize::from(!tag.is_empty()))
        .find(|line| !line.starts_with('#') && !line.is_empty())
        .unwrap_or_else(|| panic!("a URI after {tag:?} in {playlist}"))
        .to_owned()
}

/// A caption segment fetched as a receiver relays it: a native caption the
/// Source has not extracted yet is the typed 429 `sharing_resource_busy`, and
/// a client asks again after its `Retry-After`, here at most ten times.
async fn caption_segment(
    address: std::net::SocketAddr,
    operation: &str,
    fixture: &RealSourceStartFixture,
    base: &Value,
    uri: &str,
) -> String {
    let mut request = base.clone();
    request["resource"] = json!(base["resource"]
        .as_str()
        .expect("base resource")
        .rsplit_once('/')
        .map_or_else(|| uri.to_owned(), |(dir, _)| format!("{dir}/{uri}")));
    let body = serde_json::to_vec(&request).expect("resource body");
    let mut answers = Vec::new();
    for _ in 0..10 {
        let asked = std::time::Instant::now();
        let response = actual_resource_request(
            address,
            true,
            &format!("{operation}/resources"),
            fixture.headers.clone(),
            body.clone(),
        )
        .await;
        let status = response.status();
        let retry = response
            .headers()
            .get(axum::http::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
        let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("caption bytes");
        answers.push(format!(
            "{status} after {} ms: {}",
            asked.elapsed().as_millis(),
            String::from_utf8_lossy(&bytes)
        ));
        match (status, retry) {
            (StatusCode::OK, _) => return String::from_utf8(bytes.to_vec()).expect("WebVTT"),
            (StatusCode::TOO_MANY_REQUESTS, Some(seconds)) => {
                tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
            }
            _ => panic!("caption segment {}: {answers:#?}", request["resource"]),
        }
    }
    panic!(
        "caption segment {} still preparing: {answers:#?}",
        request["resource"]
    );
}

/// The fixture's caption runs 0.2 to 1.8 s of film. Resumed at 1.5 s the
/// copy lands on the keyframe at 1.0 s, so the player's zero is that landing
/// and the caption belongs on screen from player time 0 until 1.8 s of film,
/// that is `1800 - origin` ms. Before the origin named the landing, the
/// map's playlist-local `MPEGTS` and the head-of-title origin cancelled out;
/// with the origin right, a map that is not in the video's clock moves every
/// caption of a resumed copy early by the landing, and this one ends before
/// zero and is dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_a_resumed_copys_captions_play_with_its_picture() {
    let mut fixture =
        real_source_start_fixture_with(SourceFixtureMode::RangeNativeCopy, None).await;
    fixture.keep_fixture_membership_stable().await;
    // A caption window is extracted under a Source copy permit of its own,
    // beside the one the running copy holds; the fixture's 4-thread pool fits
    // one. This test is about where captions are shown, so its node has room
    // for both.
    fixture
        .state
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "8")
        .await
        .expect("a pool with room for the copy and its caption window");
    let mut recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    recipe["session"]["start"] = json!(1.5);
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
    assert_eq!(
        status,
        StatusCode::OK,
        "resumed native Start: {}",
        String::from_utf8_lossy(&bytes)
    );
    let decoded = crate::http::decode_source_start_response(&bytes, &fixture.reference)
        .expect("strict Source envelope");
    let start = decoded.response();
    let origin = start.media_origin_ms.expect("signed bounded origin");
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
    let text = |bytes: axum::body::Bytes| String::from_utf8(bytes.to_vec()).expect("text");
    let fetch = |base: Value, uri: String| {
        let fixture = &fixture;
        let operation = &operation;
        async move { actual_range_resource(address, operation, fixture, &base, &uri).await }
    };
    let master_uri = recipe["resource"].as_str().expect("master").to_owned();
    let (master, master_text) = fetch(recipe.clone(), master_uri.clone()).await;
    let master_text = text(master_text);
    // The picture: the video variant's init and first segment.
    let (variant, variant_text) =
        fetch(master.clone(), uri_after(&master_text, "#EXT-X-STREAM-INF")).await;
    let variant_text = text(variant_text);
    let mut reader = plurx_core::fmp4::FragmentReader::new();
    for uri in [
        uri_after(&variant_text, "#EXT-X-MAP"),
        uri_after(&variant_text, ""),
    ] {
        reader.push(&fetch(variant.clone(), uri).await.1);
    }
    let Some(plurx_core::fmp4::Unit::Init(init)) = reader.next_unit().expect("served init") else {
        panic!("the variant begins with an initialization segment");
    };
    let Some(plurx_core::fmp4::Unit::Fragment(fragment)) =
        reader.next_unit().expect("served segment")
    else {
        panic!("the first segment is a fragment");
    };
    // hls.js `initPTS`: the earliest decode time over the first fragment's
    // tracks.
    let init_pts = fragment
        .tracks
        .iter()
        .filter_map(|track| {
            let timescale = init.track(track.track_id)?.timescale;
            Some(track.base_decode_time as f64 / f64::from(timescale))
        })
        .fold(f64::INFINITY, f64::min);
    assert!(init_pts.is_finite(), "a track in the first fragment");
    // The captions: the subtitle rendition's first segment.
    let (subtitles, subtitles_text) = fetch(
        master.clone(),
        uri_after(&master_text, "#EXT-X-MEDIA:TYPE=SUBTITLES"),
    )
    .await;
    let subtitles_text = text(subtitles_text);
    let vtt = caption_segment(
        address,
        &operation,
        &fixture,
        &subtitles,
        &uri_after(&subtitles_text, ""),
    )
    .await;
    let shown = player_cues(&vtt, init_pts);
    let _ = stop.send(());
    let _ = server.await;
    fixture.shutdown().await;
    // The player's zero is the first served sample. The fixture's container
    // starts at zero and its copy keeps the source's clock, so that sample's
    // decode time is its film time: the landing.
    let landing_ms = (init_pts * 1000.0).round() as i64;
    assert!(
        (800..=1_000).contains(&landing_ms),
        "the copy lands on the keyframe at 1 s: {landing_ms} ms (origin {origin} ms)"
    );
    // One cue, from player zero to the film's 1.8 s; 1 ms for the rounding of
    // a 90 kHz map and millisecond cue times.
    assert!(
        matches!(shown.as_slice(), [(0, end)] if (end - (1_800 - landing_ms)).abs() <= 1),
        "the caption is on screen while its film time plays (landing {landing_ms} ms, \
         origin {origin} ms): shown {shown:?}\n{vtt}"
    );
}
