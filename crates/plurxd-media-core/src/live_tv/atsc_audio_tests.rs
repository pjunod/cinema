//! ATSC audio regressions: delivery decisions and decodable live HLS output.

use super::*;
use crate::live_tv_delivery::{resolve_live_delivery, LiveSourceAudioTrack};

fn playback(codec: &str, aac_channels: u8) -> LivePlaybackRequest {
    serde_json::from_value(serde_json::json!({
        "v": 1,
        "caps": {
            "v": 2,
            "video": [{"codec":"hevc","profiles":["main","main10"],"max_height":2160,"present":[]}],
            "audio": [codec, "aac"], "containers": ["fmp4", "mpegts"], "transports": ["hls"]
        },
        "hls_formats": [
            {"container":"fmp4","video":"hevc","audio":codec},
            {"container":"fmp4","video":"hevc","audio":"aac"}
        ],
        "video_limits": [{"codec":"hevc","max_width":3840,"max_height":2160,
            "max_frame_rate":{"num":60,"den":1},"interlaced":false}],
        "audio_limits": [{"codec":codec,"max_channels":32},{"codec":"aac","max_channels":aac_channels}]
    }))
    .expect("live playback envelope")
}

fn source(codec: &str, channels: Option<u8>) -> LiveSourceFacts {
    LiveSourceFacts {
        video_codec: Some("hevc".into()),
        video_profile: Some("main10".into()),
        width: Some(1280),
        height: Some(720),
        bit_depth: Some(10),
        field_order: Some("progressive".into()),
        audio_codec: Some(codec.into()),
        audio_sample_rate: Some(48000),
        audio_channels: channels,
        ..LiveSourceFacts::default()
    }
}

fn support() -> LiveExecutionSupport {
    LiveExecutionSupport {
        video_encode: false,
        audio_encode: true,
        tone_map: false,
    }
}

#[test]
fn atsc_aac_conversion_bounds_unknown_and_immersive_channels() {
    // The ceiling is the player's AAC limit, 5.1, and the source layout when
    // the probe learned it. An unknown layout keeps the ceiling and lets the
    // encode negotiate the real layout from the first decoded frame; it is
    // no longer collapsed to stereo before a frame was seen.
    for (channels, limit, expected, layouts) in [
        (Some(12), 32, 6, "5.1|stereo|mono"),
        (Some(12), 2, 2, "stereo|mono"),
        (Some(6), 6, 6, "5.1|stereo|mono"),
        (Some(1), 2, 1, "mono"),
        (Some(0), 6, 6, "5.1|stereo|mono"),
        (None, 6, 6, "5.1|stereo|mono"),
        (Some(0), 1, 1, "mono"),
        (Some(2), 6, 2, "stereo|mono"),
    ] {
        let plan = resolve_live_delivery(
            &source("ac4", channels),
            Some(&playback("ac3", limit)),
            &LiveQualityPolicy::default(),
            &support(),
        )
        .expect("AAC route");
        assert_eq!(plan.video_action, LiveTrackAction::Copy);
        assert_eq!(plan.audio_action, LiveTrackAction::Encode);
        assert_eq!(plan.output.audio_channels, expected);
        let system = SystemInfo {
            ffmpeg: "ffmpeg".into(),
            ..SystemInfo::default()
        };
        let plan = LiveTvTranscodePlan::new(&system, plan, None, None).expect("plan");
        let command =
            live_ffmpeg_command(&system, &plan, Path::new("/fixture/live")).expect("command");
        let args: Vec<_> = command.as_std().get_args().collect();
        assert!(
            !args.iter().any(|argument| *argument == "-ac"),
            "the encode negotiates its layout, it never pins a channel count"
        );
        let expected_filter = format!("aformat=channel_layouts={layouts}");
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "-af" && pair[1] == expected_filter.as_str()),
            "{channels:?}/{limit}: {args:?}"
        );
    }
}

#[test]
fn atsc_zero_probe_values_are_unknown_not_output_parameters() {
    let facts = parse_probe_facts(
        br#"{"streams":[
        {"codec_type":"video","codec_name":"hevc","width":1280,"height":720},
        {"codec_type":"audio","codec_name":"ac4","sample_rate":"0","channels":0}
    ]}"#,
    )
    .expect("incomplete AC-4 facts are still usable for conversion");
    assert_eq!(facts.audio_channels, None);
    assert_eq!(facts.audio_sample_rate, None);
}

#[test]
fn atsc_incomplete_audio_facts_cannot_select_copy() {
    for (channels, rate) in [
        (Some(0), Some(48000)),
        (None, Some(48000)),
        (Some(2), Some(0)),
        (Some(2), None),
    ] {
        let mut source = source("aac", channels);
        source.audio_sample_rate = rate;
        let plan = resolve_live_delivery(
            &source,
            Some(&playback("aac", 2)),
            &LiveQualityPolicy::default(),
            &support(),
        )
        .expect("conversion can wait for decoder facts");
        assert_eq!(plan.audio_action, LiveTrackAction::Encode);
        assert_eq!(plan.video_action, LiveTrackAction::Copy);
        // A known stereo layout bounds the encode at stereo; an unknown one
        // leaves the player's ceiling in place for the decoder to fill.
        let expected = if channels.is_some_and(|value| value > 0) {
            2
        } else {
            6
        };
        assert_eq!(plan.output.audio_channels, expected);
    }
}

#[test]
fn atsc_ac3_fmp4_converts_audio_and_preserves_video() {
    let plan = resolve_live_delivery(
        &source("ac3", Some(6)),
        Some(&playback("ac3", 6)),
        &LiveQualityPolicy::default(),
        &support(),
    )
    .expect("safe fMP4 route");
    assert_eq!(plan.audio_action, LiveTrackAction::Encode);
    assert_eq!(plan.video_action, LiveTrackAction::Copy);
    assert_eq!(plan.output.audio_codec, "aac");
    assert_eq!(plan.output.audio_channels, 6);
    assert!(plan
        .reasons
        .iter()
        .any(|reason| reason.code == "audio_muxer_incompatible"));
}

#[test]
fn atsc_ac3_fmp4_requires_claimed_aac_and_an_encoder() {
    let source = source("ac3", Some(2));
    let mut request = playback("ac3", 2);
    let unavailable = LiveExecutionSupport {
        audio_encode: false,
        ..support()
    };
    let error = resolve_live_delivery(
        &source,
        Some(&request),
        &LiveQualityPolicy::default(),
        &unavailable,
    )
    .expect_err("no audio encoder");
    assert!(error.starts_with("audio_conversion_unavailable:"));
    request.hls_formats.retain(|format| format.audio == "ac3");
    let error = resolve_live_delivery(
        &source,
        Some(&request),
        &LiveQualityPolicy::default(),
        &support(),
    )
    .expect_err("no claimed AAC route");
    assert!(error.starts_with("client_route_unsupported:"));
}

#[test]
fn atsc_ac3_transport_stream_copy_gets_a_complete_probe_budget() {
    let mut request = playback("ac3", 2);
    for format in &mut request.hls_formats {
        format.container = "mpegts".into();
    }
    // H.264/AC-3 in MPEG-TS remains a supported copy route.
    let mut source = source("ac3", Some(2));
    source.video_codec = Some("h264".into());
    source.video_profile = Some("high".into());
    request.caps["video"][0]["codec"] = "h264".into();
    request.caps["video"][0]["profiles"] = serde_json::json!(["high"]);
    request.video_limits[0].codec = "h264".into();
    for format in &mut request.hls_formats {
        format.video = "h264".into();
    }
    let delivery = resolve_live_delivery(
        &source,
        Some(&request),
        &LiveQualityPolicy::default(),
        &support(),
    )
    .expect("MPEG-TS copy");
    assert_eq!(delivery.audio_action, LiveTrackAction::Copy);
    let system = SystemInfo {
        ffmpeg: "ffmpeg".into(),
        ..SystemInfo::default()
    };
    let plan = LiveTvTranscodePlan::new(&system, delivery, None, None).expect("plan");
    let command = live_ffmpeg_command(&system, &plan, Path::new("/fixture/live")).expect("command");
    let args: Vec<_> = command.as_std().get_args().collect();
    assert!(args
        .windows(2)
        .any(|pair| pair[0] == "-probesize" && pair[1] == "2097152"));
    assert!(args
        .windows(2)
        .any(|pair| pair[0] == "-analyzeduration" && pair[1] == "2000000"));
}

#[tokio::test]
async fn atsc_audio_failures_retain_a_sanitized_cause_across_stderr_chunks() {
    for (message, expected) in [
        (
            "Unsupported channel layout \"7.1.4\"",
            "FFmpeg rejected the requested audio channel layout",
        ),
        (
            "Neither number of channels nor channel layout specified",
            "FFmpeg could not initialize live audio because the input channel layout was unknown",
        ),
        (
            "sample rate not set",
            "FFmpeg could not mux live audio because the input sample rate was unknown",
        ),
    ] {
        let (mut writer, reader) = tokio::io::duplex(1);
        let diagnostic = Arc::new(StdMutex::new(None));
        let retained = Arc::clone(&diagnostic);
        let read = capture_live_stderr(
            reader,
            Arc::new(AtomicBool::new(false)),
            retained,
            Arc::new(StdMutex::new(None)),
            Arc::new(AtomicI64::new(0)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(std::sync::Mutex::new(None)),
            LiveInputAudio::Ordinal(0),
        );
        let write = async {
            writer
                .write_all(
                    format!("Input #0, http://private.invalid/token\nStream mapping:\n{message}\n")
                        .as_bytes(),
                )
                .await
                .expect("stderr");
            drop(writer);
        };
        tokio::join!(read, write);
        let fact = *diagnostic.lock().expect("diagnostic");
        assert_eq!(fact, Some(expected));
        let error = classify_live_source_error(
            Err(LiveTvError::StreamFailed(
                "FFmpeg exited with status 234".into(),
            )),
            false,
            fact,
        )
        .expect_err("terminal failure");
        assert!(error.to_string().contains(expected));
        assert!(!error.to_string().contains("private.invalid"));
        assert!(
            classify_live_source_error(Ok(()), false, fact).is_ok(),
            "viewer cancellation is not a decoder failure"
        );
    }
}

async fn media_output(command: &mut tokio::process::Command) -> std::process::Output {
    command.kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(30), command.output())
        .await
        .expect("media deadline")
        .expect("media process");
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

async fn verify_ac3_capture(bytes: Vec<u8>) {
    let system = SystemInfo {
        ffmpeg: plurx_core::testfixtures::ffmpeg(),
        ffprobe: plurx_core::testfixtures::ffprobe(),
        ..SystemInfo::default()
    };
    let root = crate::test_tempdir().expect("live audio scratch");
    let source = probe_live_source(&system, root.path(), &bytes, SourceProbeWork::VIEWER)
        .await
        .expect("capture probe");
    assert_eq!(source.audio_codec.as_deref(), Some("ac3"));
    let delivery = resolve_live_delivery(
        &source,
        Some(&playback("ac3", 6)),
        &LiveQualityPolicy::default(),
        &support(),
    )
    .expect("capture delivery");
    assert_eq!(delivery.video_action, LiveTrackAction::Copy);
    assert_eq!(delivery.audio_action, LiveTrackAction::Encode);
    let plan = LiveTvTranscodePlan::new(&system, delivery, None, None).expect("capture plan");
    let (mut child, _job) = spawn_live_ffmpeg(&system, &plan, root.path()).expect("live command");
    let mut stdin = child.stdin.take().expect("tuner pipe");
    let feed = async {
        let written = stdin.write_all(&bytes).await;
        let publication = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if inspect_scratch(root.path())
                    .await
                    .expect("scratch inventory")
                    .is_some()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await;
        drop(stdin);
        (written, publication)
    };
    let ((written, publication), result) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(feed, child.wait_with_output())
    })
    .await
    .expect("live deadline");
    let result = result.expect("live process exit");
    assert!(
        written.is_ok() && publication.is_ok() && result.status.success(),
        "live publication must precede EOF: {written:?}, {publication:?}, {}",
        String::from_utf8_lossy(&result.stderr)
    );
    // Publication above was observed with stdin open. Close only this replay
    // manifest so an offline verifier does not poll the finished live window.
    let manifest = tokio::fs::read_to_string(root.path().join("index.m3u8"))
        .await
        .expect("live playlist");
    let playlist = root.path().join("replay.m3u8");
    tokio::fs::write(&playlist, format!("{manifest}\n#EXT-X-ENDLIST\n"))
        .await
        .expect("finite replay manifest");
    let mut probe = tokio::process::Command::new(&system.ffprobe);
    probe
        .args(["-v", "error", "-show_streams", "-of", "json"])
        .arg(&playlist);
    let facts: serde_json::Value =
        serde_json::from_slice(&media_output(&mut probe).await.stdout).expect("HLS facts");
    let streams = facts["streams"].as_array().expect("HLS streams");
    assert!(streams.iter().any(|s| s["codec_name"] == "hevc"));
    assert!(streams
        .iter()
        .any(|s| s["codec_name"] == "aac" && s["sample_rate"] == "48000"));
    let mut decode = tokio::process::Command::new(&system.ffmpeg);
    decode
        .args(["-v", "error", "-xerror", "-nostdin", "-i"])
        .arg(&playlist)
        .args(["-map", "0:v:0", "-map", "0:a:0", "-f", "null", "-"]);
    let decoded = media_output(&mut decode).await;
    assert!(
        decoded.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&decoded.stderr)
    );
}

#[tokio::test]
async fn atsc_delayed_ac3_produces_decodable_live_fmp4() {
    let mut generate = tokio::process::Command::new(plurx_core::testfixtures::ffmpeg());
    generate.args([
        "-v",
        "error",
        "-nostdin",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=128x72:rate=60",
        "-itsoffset",
        "2",
        "-f",
        "lavfi",
        "-i",
        "sine=sample_rate=48000",
        "-t",
        "10",
        "-c:v",
        "libx265",
        "-preset",
        "ultrafast",
        "-x265-params",
        "keyint=60:min-keyint=60:scenecut=0:bframes=0:log-level=none:pools=1",
        "-c:a",
        "ac3",
        "-ac",
        "2",
        "-f",
        "mpegts",
        "pipe:1",
    ]);
    verify_ac3_capture(media_output(&mut generate).await.stdout).await;
}

#[tokio::test]
#[ignore = "requires the private 128.1 capture in PLURX_ATSC3_AC3_CAPTURE"]
async fn atsc_supplied_ac3_capture_produces_decodable_live_fmp4() {
    let path = std::env::var_os("PLURX_ATSC3_AC3_CAPTURE").expect("set the supplied capture path");
    verify_ac3_capture(tokio::fs::read(path).await.expect("read capture")).await;
}

fn track(index: u8, codec: &str, channels: u8, language: Option<&str>) -> LiveSourceAudioTrack {
    LiveSourceAudioTrack {
        index,
        id: None,
        codec: Some(codec.into()),
        sample_rate: Some(48000),
        channels: Some(channels),
        layout: None,
        language: language.map(str::to_owned),
        described: false,
    }
}

/// The main audio is never displaced by described video, however much
/// better its codec or layout looks to the ranking.
#[test]
fn atsc_described_audio_never_beats_the_main_track() {
    let mut source = source("ac4", Some(2));
    let mut described = track(1, "ac3", 6, Some("eng"));
    described.described = true;
    source.audio_tracks = vec![track(0, "ac4", 2, Some("eng")), described];
    let plan = resolve_live_delivery(
        &source,
        Some(&playback("ac3", 6)),
        &LiveQualityPolicy::default(),
        &support(),
    )
    .expect("route");
    assert_eq!(plan.audio_track, 0);
}

/// `und` is no tag, and an untagged first track keeps the choice among
/// untagged tracks rather than admitting every language.
#[test]
fn atsc_untagged_first_track_admits_only_untagged_tracks() {
    let mut source = source("ac3", Some(2));
    source.audio_tracks = vec![
        track(0, "ac3", 2, Some("und")),
        track(1, "ac3", 6, Some("spa")),
        track(2, "ac3", 6, None),
    ];
    let plan = resolve_live_delivery(
        &source,
        Some(&playback("ac3", 6)),
        &LiveQualityPolicy::default(),
        &support(),
    )
    .expect("route");
    assert_eq!(plan.audio_track, 2, "{:?}", plan.reasons);
}

/// On a player that takes HEVC only in fMP4, AC-3 is not a copy (it would be
/// converted for the init-file race), so a true AAC copy beside it wins.
#[test]
fn atsc_fmp4_only_player_prefers_a_true_aac_copy_to_a_converted_ac3() {
    let mut source = source("ac3", Some(6));
    source.audio_tracks = vec![track(0, "ac3", 6, None), track(1, "aac", 2, None)];
    let plan = resolve_live_delivery(
        &source,
        Some(&playback("ac3", 6)),
        &LiveQualityPolicy::default(),
        &support(),
    )
    .expect("route");
    assert_eq!(plan.audio_track, 1);
    assert_eq!(plan.audio_action, LiveTrackAction::Copy);
    assert_eq!(plan.output.audio_codec, "aac");
}

/// The live open maps the selected track by its PID when the probe saw one,
/// so a stream the runtime demuxer has not classified cannot shift the
/// ordinal onto another track.
#[test]
fn atsc_selected_track_is_mapped_by_pid() {
    let mut source = source("ac4", Some(6));
    let mut simulcast = track(1, "ac3", 6, Some("eng"));
    simulcast.id = Some(0x33);
    source.audio_tracks = vec![track(0, "ac4", 6, Some("eng")), simulcast];
    let mut playback = playback("ac3", 6);
    playback.hls_formats.push(
        serde_json::from_value(serde_json::json!(
            {"container":"mpegts","video":"hevc","audio":"ac3"}
        ))
        .expect("format"),
    );
    let plan = resolve_live_delivery(
        &source,
        Some(&playback),
        &LiveQualityPolicy::default(),
        &support(),
    )
    .expect("route");
    let system = SystemInfo {
        ffmpeg: "ffmpeg".into(),
        ..SystemInfo::default()
    };
    let plan = LiveTvTranscodePlan::new(&system, plan, None, None).expect("plan");
    let command = live_ffmpeg_command(&system, &plan, Path::new("/fixture/live")).expect("command");
    let args: Vec<_> = command.as_std().get_args().collect();
    assert!(
        args.windows(2)
            .any(|pair| pair[0] == "-map" && pair[1] == "0:i:0x33"),
        "{args:?}"
    );
}

/// The VPM ATSC 3.0 mux (157.1) carries AC-4 5.1 first and an AC-3 5.1
/// simulcast beside it. A player that takes AC-3 gets it untouched instead of
/// an AC-4 decode plus an AAC encode.
#[test]
fn atsc_copyable_simulcast_track_beats_the_first_track_needing_conversion() {
    let mut source = source("ac4", Some(6));
    source.audio_tracks = vec![
        track(0, "ac4", 6, Some("eng")),
        track(1, "ac3", 6, Some("eng")),
        track(2, "ac3", 1, Some("spa")),
        track(3, "ac3", 1, Some("eng")),
    ];
    let mut playback = playback("ac3", 6);
    playback.hls_formats.push(
        serde_json::from_value(serde_json::json!(
            {"container":"mpegts","video":"hevc","audio":"ac3"}
        ))
        .expect("format"),
    );
    let plan = resolve_live_delivery(
        &source,
        Some(&playback),
        &LiveQualityPolicy::default(),
        &support(),
    )
    .expect("copy route");
    assert_eq!(plan.video_action, LiveTrackAction::Copy);
    assert_eq!(plan.audio_action, LiveTrackAction::Copy);
    assert_eq!(plan.audio_track, 1);
    assert_eq!(plan.source.audio_codec.as_deref(), Some("ac3"));
    assert_eq!(plan.output.audio_codec, "ac3");
    assert_eq!(plan.output.audio_channels, 6);
    // fMP4 would race the AC-3 init file; the player claimed MPEG-TS for
    // this pair, so the copy rides MPEG-TS instead of being converted.
    assert_eq!(plan.packaging, LivePackaging::Mpegts);
    assert!(plan
        .reasons
        .iter()
        .any(|reason| reason.code == "container_switched"));
    let system = SystemInfo {
        ffmpeg: "ffmpeg".into(),
        ..SystemInfo::default()
    };
    let plan = LiveTvTranscodePlan::new(&system, plan, None, None).expect("plan");
    let command = live_ffmpeg_command(&system, &plan, Path::new("/fixture/live")).expect("command");
    let args: Vec<_> = command.as_std().get_args().collect();
    assert!(args
        .windows(2)
        .any(|pair| pair[0] == "-map" && pair[1] == "0:a:1"));
    assert!(args
        .windows(2)
        .any(|pair| pair[0] == "-c:a" && pair[1] == "copy"));
}

/// The same mux on a player that only takes fMP4 for HEVC (Apple): the AC-3
/// simulcast is still the better encode source than AC-4, and the fMP4 rule
/// converts it to AAC at the full 5.1 ceiling.
#[test]
fn atsc_fmp4_only_player_converts_the_simulcast_rather_than_decoding_ac4() {
    let mut source = source("ac4", Some(6));
    source.audio_tracks = vec![
        track(0, "ac4", 6, Some("eng")),
        track(1, "ac3", 6, Some("eng")),
    ];
    let plan = resolve_live_delivery(
        &source,
        Some(&playback("ac3", 6)),
        &LiveQualityPolicy::default(),
        &support(),
    )
    .expect("route");
    assert_eq!(plan.video_action, LiveTrackAction::Copy);
    assert_eq!(plan.audio_action, LiveTrackAction::Encode);
    assert_eq!(plan.audio_track, 1);
    assert_eq!(plan.packaging, LivePackaging::Fmp4);
    assert_eq!(plan.output.audio_codec, "aac");
    assert_eq!(plan.output.audio_channels, 6);
    assert!(plan
        .reasons
        .iter()
        .any(|reason| reason.code == "audio_muxer_incompatible"));
}

/// Track selection never changes the language: a fuller Spanish track and an
/// untagged track both lose to the tagged primary-language track.
#[test]
fn atsc_track_selection_stays_in_the_primary_language() {
    let mut source = source("ac4", Some(2));
    source.audio_tracks = vec![
        track(0, "ac4", 2, Some("eng")),
        track(1, "ac3", 6, Some("spa")),
        track(2, "ac3", 2, None),
    ];
    let plan = resolve_live_delivery(
        &source,
        Some(&playback("ac3", 6)),
        &LiveQualityPolicy::default(),
        &support(),
    )
    .expect("route");
    assert_eq!(plan.audio_track, 0, "{:?}", plan.reasons);
    assert_eq!(plan.source.audio_codec.as_deref(), Some("ac4"));
}

/// With nothing copyable, the robust decode wins over AC-4 and a fuller
/// layout wins among equals; the first track is the tie-break.
#[test]
fn atsc_encode_source_prefers_robust_decoders_then_fuller_layouts() {
    let mut source = source("ac4", Some(6));
    source.audio_tracks = vec![
        track(0, "ac4", 6, None),
        track(1, "mp2", 2, None),
        track(2, "mp2", 6, None),
    ];
    let plan = resolve_live_delivery(
        &source,
        Some(&playback("ac3", 6)),
        &LiveQualityPolicy::default(),
        &support(),
    )
    .expect("route");
    assert_eq!(plan.audio_action, LiveTrackAction::Encode);
    assert_eq!(plan.audio_track, 2);

    let mut single = source.clone();
    single.audio_tracks.clear();
    let plan = resolve_live_delivery(
        &single,
        Some(&playback("ac3", 6)),
        &LiveQualityPolicy::default(),
        &support(),
    )
    .expect("route");
    assert_eq!(
        plan.audio_track, 0,
        "a probe without a track list keeps the flat facts"
    );
    assert_eq!(plan.source.audio_codec.as_deref(), Some("ac4"));
}

#[test]
fn atsc_probe_lists_every_audio_track_with_its_language() {
    let facts = parse_probe_facts(
        br#"{"streams":[
        {"codec_type":"video","codec_name":"hevc","width":1920,"height":1080},
        {"codec_type":"audio","codec_name":"ac4","sample_rate":"46034","channels":6,"channel_layout":"5.1(side)","tags":{"language":"eng"}},
        {"codec_type":"data","codec_name":"bin_data"},
        {"codec_type":"audio","codec_name":"ac3","sample_rate":"48000","channels":6,"channel_layout":"5.1(side)","tags":{"language":"eng"}},
        {"codec_type":"audio","codec_name":"ac3","sample_rate":"48000","channels":1,"channel_layout":"mono","tags":{"language":"spa"}}
    ]}"#,
    )
    .expect("facts");
    assert_eq!(facts.audio_codec.as_deref(), Some("ac4"));
    assert_eq!(facts.audio_tracks.len(), 3);
    assert_eq!(facts.audio_tracks[1].index, 1);
    assert_eq!(facts.audio_tracks[1].codec.as_deref(), Some("ac3"));
    assert_eq!(facts.audio_tracks[1].channels, Some(6));
    assert_eq!(facts.audio_tracks[2].language.as_deref(), Some("spa"));
    assert_eq!(facts.audio_tracks[1].id, None);
    let facts = parse_probe_facts(
        br#"{"streams":[
        {"codec_type":"video","codec_name":"hevc","width":1920,"height":1080,"id":"0x31"},
        {"codec_type":"audio","codec_name":"ac3","sample_rate":"48000","channels":6,"id":"0x33","disposition":{"default":1,"visual_impaired":0}},
        {"codec_type":"audio","codec_name":"ac3","sample_rate":"48000","channels":1,"id":"0x35","disposition":{"visual_impaired":1}}
    ]}"#,
    )
    .expect("facts");
    assert_eq!(facts.audio_tracks[0].id, Some(0x33));
    assert!(!facts.audio_tracks[0].described);
    assert!(facts.audio_tracks[1].described);
    assert_eq!(facts.audio_tracks[1].map_specifier(), "0:i:0x35");
}

#[test]
fn atsc_encoded_channel_layouts_follow_the_ceiling() {
    use crate::live_tv_delivery::encoded_channel_layouts;
    assert_eq!(encoded_channel_layouts(1), "mono");
    assert_eq!(encoded_channel_layouts(2), "stereo|mono");
    assert_eq!(encoded_channel_layouts(5), "stereo|mono");
    assert_eq!(encoded_channel_layouts(6), "5.1|stereo|mono");
    assert_eq!(encoded_channel_layouts(8), "5.1|stereo|mono");
    // A layout without an ADTS channel configuration would be signalled as
    // configuration 0 plus a PCE, which browsers cannot start.
    for ceiling in 1..=8 {
        assert!(
            !encoded_channel_layouts(ceiling).contains("(side)"),
            "{ceiling}"
        );
    }
}

/// The input description a real HDHomeRun ATSC 3.0 channel produced in the
/// live FFmpeg that Cinema starts (captured 2026-12-04, channel 103.1). Its
/// main audio is AC-4 7.1.4 on PID 0x32; a Spanish stereo track follows on
/// PID 0x33, after a data stream.
const ATSC3_103_1_BANNER: &[u8] = br#"Input #0, mpegts, from 'pipe:0':
  Duration: N/A, start: 63934.907422, bitrate: N/A
  Program 3 
  Stream #0:0[0x31]: Video: hevc (Main 10) ([36][0][0][0] / 0x0024), yuv420p10le(tv, bt709), 1920x1080 [SAR 1:1 DAR 16:9], 59.94 fps, 59.94 tbr, 90k tbn, start 63934.924111
  Stream #0:1[0x32](eng): Audio: ac4 (AC-4 / 0x342D4341), 46034 Hz, 7.1.4, fltp, start 63934.907422
  Stream #0:2[0x39](eng): Data: bin_data (STPP / 0x50505453), start 63934.907422
  Stream #0:3[0x33](spa): Audio: ac4 (AC-4 / 0x342D4341), 46034 Hz, stereo, fltp, start 63934.907422
Stream mapping:
  Stream #0:0 -> #0:0 (copy)
  Stream #0:1 -> #0:1 (ac4 (native) -> aac (native))
"#;

fn atsc3_103_1_track(
    index: u8,
    id: u32,
    channels: u8,
    layout: &str,
    language: &str,
) -> LiveSourceAudioTrack {
    LiveSourceAudioTrack {
        index,
        id: Some(id),
        codec: Some("ac4".into()),
        sample_rate: Some(48000),
        channels: Some(channels),
        layout: Some(layout.into()),
        language: Some(language.into()),
        described: false,
    }
}

/// The plan Cinema made for 103.1: HEVC copied, the English AC-4 track
/// (PID 0x32, 12 channels) selected.
fn atsc3_103_1_plan(audio_action: LiveTrackAction) -> LiveDeliveryPlan {
    LiveDeliveryPlan {
        source: LiveSourceFacts {
            video_codec: Some("hevc".into()),
            video_profile: Some("main10".into()),
            width: Some(1920),
            height: Some(1080),
            bit_depth: Some(10),
            field_order: Some("progressive".into()),
            audio_codec: Some("ac4".into()),
            audio_sample_rate: Some(48000),
            audio_channels: Some(12),
            audio_layout: Some("7.1.4".into()),
            audio_tracks: vec![
                atsc3_103_1_track(0, 0x32, 12, "7.1.4", "eng"),
                atsc3_103_1_track(1, 0x33, 2, "stereo", "spa"),
            ],
            ..LiveSourceFacts::default()
        },
        output: crate::live_tv_delivery::LiveDeliveryOutput {
            container: "fmp4".into(),
            video_codec: "hevc".into(),
            audio_codec: "aac".into(),
            width: 1920,
            height: 1080,
            bit_depth: Some(10),
            frame_rate: None,
            hdr: None,
            audio_channels: 2,
        },
        video_action: LiveTrackAction::Copy,
        constrained_baseline: false,
        audio_action,
        audio_track: 0,
        packaging: LivePackaging::Fmp4,
        reasons: vec![crate::live_tv_delivery::LiveDeliveryReason {
            code: "test_fixture".into(),
            explanation: "the ATSC 3.0 103.1 plan".into(),
        }],
        deinterlace: false,
        deinterlace_output: None,
        max_bitrate_bps: None,
    }
}

#[test]
fn channel_layouts_with_three_parts_or_names_parse_to_their_channel_count() {
    for (layout, channels) in [
        ("mono", 1),
        ("stereo", 2),
        ("downmix", 2),
        ("2.1", 3),
        ("quad", 4),
        ("5.1", 6),
        ("hexagonal", 6),
        ("7.1", 8),
        ("5.1.2", 8),
        ("octagonal", 8),
        ("cube", 8),
        ("5.1.4", 10),
        ("7.1.4", 12),
        ("7.2.3", 12),
        ("hexadecagonal", 16),
        ("9.1.6", 16),
        ("22.2", 24),
    ] {
        assert_eq!(audio_layout_channels(layout), Some(channels), "{layout}");
    }
    for unknown in ["", "7", "7.1.x", "surround", "0.0", "200.200"] {
        assert_eq!(audio_layout_channels(unknown), None, "{unknown}");
    }
    assert_eq!(
        parse_source_audio("Stream #0:1[0x32](eng): Audio: ac4, 48000 Hz, 7.1.4, fltp"),
        (Some(12), Some("7.1.4".to_owned()))
    );
    assert_eq!(
        parse_source_audio("Stream #0:1: Audio: eac3, 48000 Hz, 5.1(side), fltp"),
        (Some(6), Some("5.1".to_owned()))
    );
    assert_eq!(
        parse_source_audio("Stream #0:1: Audio: pcm_s16le, 48000 Hz, quad(side), s16"),
        (Some(4), Some("quad".to_owned()))
    );
    assert_eq!(
        parse_source_audio(
            "Stream #0:1: Audio: pcm_s16le, 48000 Hz, 6 channels (FL+FR+FC+LFE+BL+BR), s16"
        ),
        (Some(6), None)
    );
    assert_eq!(
        parse_source_audio("Stream #0:1: Audio: ac4, 48000 Hz, 7.1.x, fltp"),
        (None, None)
    );
}

#[test]
fn atsc3_input_description_reads_the_mapped_audio_track_only() {
    let english = parse_live_source_format(ATSC3_103_1_BANNER, 0, LiveInputAudio::Pid(0x32))
        .expect("103.1 input facts");
    assert_eq!(english.video_width, Some(1920));
    assert_eq!(english.video_height, Some(1080));
    assert_eq!(english.audio_channels, Some(12));
    assert_eq!(english.audio_layout.as_deref(), Some("7.1.4"));

    let spanish = parse_live_source_format(ATSC3_103_1_BANNER, 0, LiveInputAudio::Pid(0x33))
        .expect("103.1 input facts");
    assert_eq!(spanish.audio_channels, Some(2));
    // Ordinal addressing counts audio streams only, skipping the data stream.
    let second = parse_live_source_format(ATSC3_103_1_BANNER, 0, LiveInputAudio::Ordinal(1))
        .expect("103.1 input facts");
    assert_eq!(second.audio_channels, Some(2));

    // A mapped stream the description does not list is unknown.
    let absent = parse_live_source_format(ATSC3_103_1_BANNER, 0, LiveInputAudio::Pid(0x99))
        .expect("103.1 video facts");
    assert_eq!(absent.audio_channels, None);
    assert_eq!(absent.audio_layout, None);

    // An unreadable layout on the mapped stream stays unknown: the next
    // audio stream's stereo must not stand in for it. Before this fix the
    // Spanish track's 2 channels were compared with the English plan's 12.
    let unreadable = String::from_utf8_lossy(ATSC3_103_1_BANNER).replace(", 7.1.4,", ", 7.1.x,");
    let unreadable = parse_live_source_format(unreadable.as_bytes(), 0, LiveInputAudio::Pid(0x32))
        .expect("103.1 input facts");
    assert_eq!(unreadable.audio_channels, None);

    // The same holds for video: only the first video stream is read.
    let banner = b"Input #0, mpegts, from 'pipe:0':
  Stream #0:0[0x31]: Video: hevc (Main 10), yuv420p10le(tv, bt709)
  Stream #0:1[0x41]: Video: h264 (High), yuv420p, 1280x720, 59.94 fps
  Stream #0:2[0x32]: Audio: ac3, 48000 Hz, stereo, fltp
Stream mapping:
";
    let video = parse_live_source_format(banner, 0, LiveInputAudio::Pid(0x32)).expect("facts");
    assert_eq!((video.video_width, video.video_height), (None, None));
    assert_eq!(video.audio_channels, Some(2));
}

#[test]
fn atsc3_103_1_plan_is_not_contradicted_by_its_own_input() {
    for action in [LiveTrackAction::Encode, LiveTrackAction::Copy] {
        let plan = atsc3_103_1_plan(action);
        let audio = LiveInputAudio::for_delivery(&plan);
        assert_eq!(audio, LiveInputAudio::Pid(0x32));
        let input =
            parse_live_source_format(ATSC3_103_1_BANNER, 0, audio).expect("103.1 input facts");
        assert_eq!(input_contradiction(&plan, &input), None, "{action:?}");
    }
    // A real disagreement on a copied track still refuses the start, and
    // names what disagreed.
    let plan = atsc3_103_1_plan(LiveTrackAction::Copy);
    let input = parse_live_source_format(ATSC3_103_1_BANNER, 0, LiveInputAudio::Pid(0x33))
        .expect("103.1 input facts");
    let contradiction = input_contradiction(&plan, &input).expect("contradiction");
    assert_eq!(
        contradiction.to_string(),
        "audio_channels planned 12, observed 2"
    );
}

#[test]
fn the_parsed_audio_stream_is_the_one_the_live_ffmpeg_maps() {
    let system = SystemInfo {
        ffmpeg: "ffmpeg".into(),
        ..SystemInfo::default()
    };
    let mut without_id = atsc3_103_1_plan(LiveTrackAction::Encode);
    without_id.audio_track = 1;
    for track in &mut without_id.source.audio_tracks {
        track.id = None;
    }
    let mut no_tracks = atsc3_103_1_plan(LiveTrackAction::Encode);
    no_tracks.source.audio_tracks.clear();
    for (delivery, expected) in [
        (
            atsc3_103_1_plan(LiveTrackAction::Encode),
            LiveInputAudio::Pid(0x32),
        ),
        (without_id, LiveInputAudio::Ordinal(1)),
        (no_tracks, LiveInputAudio::Ordinal(0)),
    ] {
        let selected = LiveInputAudio::for_delivery(&delivery);
        assert_eq!(selected, expected);
        let plan = LiveTvTranscodePlan::new(&system, delivery, None, None).expect("plan");
        let command =
            live_ffmpeg_command(&system, &plan, Path::new("/fixture/live")).expect("command");
        let args: Vec<String> = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let maps: Vec<&str> = args
            .windows(2)
            .filter(|pair| pair[0] == "-map")
            .map(|pair| pair[1].as_str())
            .collect();
        let mapped = match selected {
            LiveInputAudio::Pid(pid) => format!("0:i:{pid:#x}"),
            LiveInputAudio::Ordinal(index) => format!("0:a:{index}"),
        };
        assert!(maps.contains(&mapped.as_str()), "{maps:?} lacks {mapped}");
    }
}

#[tokio::test]
async fn the_stderr_reader_records_the_mapped_pid_not_the_next_audio_stream() {
    let input_format = Arc::new(std::sync::Mutex::new(None));
    let source_format = Arc::new(std::sync::Mutex::new(None));
    capture_live_stderr(
        ATSC3_103_1_BANNER,
        Arc::new(AtomicBool::new(false)),
        Arc::new(std::sync::Mutex::new(None)),
        Arc::clone(&source_format),
        Arc::new(AtomicI64::new(0)),
        Arc::new(AtomicBool::new(false)),
        Arc::clone(&input_format),
        LiveInputAudio::Pid(0x32),
    )
    .await;
    let input = input_format
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .expect("input facts");
    assert_eq!(input.audio_channels, Some(12));
    assert_eq!(input.audio_layout.as_deref(), Some("7.1.4"));
    // The published source format describes the same delivered track.
    let published = source_format
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .expect("published facts");
    assert_eq!(published.audio_channels, Some(12));
    let plan = atsc3_103_1_plan(LiveTrackAction::Copy);
    assert_eq!(input_contradiction(&plan, &input), None);
}
