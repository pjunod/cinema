//! The rolling (live-recovery) arm of `/hls/{session}/status` carries the
//! same `sent_stream` description as the VOD arm (API §9.7), read off the
//! plan the session recorded when it was built.
use super::*;
use plurx_core::playback::audio::{AudioAction, AudioDelivery};

fn planned(value: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"value": value, "basis": "planned"})
}

/// A 2160-line Dolby Vision Profile 7 title with a French and an English
/// soundtrack, the source every case below plans from.
fn source() -> plurx_core::domain::MediaFile {
    let mut file = profile7_file();
    file.audio_streams = vec![
        plurx_core::domain::AudioStream {
            index: 0,
            codec: "ac3".into(),
            channels: Some(6),
            language: Some("fre".into()),
            ..Default::default()
        },
        plurx_core::domain::AudioStream {
            index: 1,
            codec: "ac3".into(),
            channels: Some(6),
            language: Some("eng".into()),
            ..Default::default()
        },
    ];
    file
}

fn context(codecs: &str, codec_facts: Option<FrozenHlsCodecFacts>) -> HlsContext {
    HlsContext {
        codec_facts,
        bandwidth: None,
        file_id: 7,
        start_seconds: 0.0,
        media_origin_seconds: 0.0,
        codecs: codecs.into(),
        supplemental_codecs: None,
        frame_rate: Some(23.976),
    }
}

/// The JSON the rolling status answer carries for `session`, registered
/// under `id`; `Value::Null` when it carries no `sent_stream` key.
async fn rolling_status_sent_stream(id: &str, session: Session) -> serde_json::Value {
    use plurx_core::store::SqliteStore;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let work = crate::test_tempdir().expect("work");
    let mgr = TranscodeManager::new(
        Arc::clone(&store),
        work.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    mgr.register_session_for_test(id, Arc::new(session)).await;
    let publication = mgr
        .hls_session_status_publication(id)
        .await
        .expect("rolling status publication");
    let Ok(status) = publication.result else {
        panic!("rolling status");
    };
    assert!(
        matches!(status, HlsSessionInfo::Live(_)),
        "a registered rolling session answers the rolling arm"
    );
    let json = serde_json::to_value(&status).expect("serialize status");
    assert_eq!(json["presentation"], "live-recovery");
    json.get("sent_stream")
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

/// Every member below `session` is `{value, basis}` and every basis is the
/// plan: the envelope the VOD arm's description has (one type serializes
/// both), checked here on the rolling output itself.
fn assert_vod_shape(sent: &serde_json::Value, id: &str) {
    assert_eq!(
        sent["session"],
        serde_json::json!({"kind": "hls", "id": id})
    );
    assert_eq!(sent["packaging"], planned("hls".into()));
    let leaves = ["container"]
        .into_iter()
        .filter_map(|key| sent.get(key))
        .chain(
            ["video", "audio"]
                .into_iter()
                .filter_map(|track| sent.get(track))
                .flat_map(|track| track.as_object().expect("track object").values()),
        );
    for leaf in leaves {
        let object = leaf.as_object().expect("a {value, basis} member");
        assert_eq!(object.len(), 2, "{leaf}");
        assert!(object.contains_key("value"), "{leaf}");
        assert_eq!(object["basis"], "planned", "{leaf}");
    }
    // The description round-trips through the shared type.
    let typed: plurx_core::playback::sent_stream::SentStream =
        serde_json::from_value(sent.clone()).expect("the shared SentStream type");
    assert!(typed.describes(plurx_core::playback::sent_stream::SentSessionKind::Hls, id));
}

#[tokio::test]
async fn rolling_status_describes_the_encode_the_session_planned() {
    let dir = crate::test_tempdir().expect("session dir");
    let mut session = test_session(dir.path().to_path_buf());
    session.kind = SessionKind::Transcode { height: 1080 };
    session.grade = OutputGrade::Hdr10;
    session.source_audio_index = Some(1);
    // The frozen master inputs: output geometry from the plan, CODECS whose
    // sample entry names the encoder family, and the legacy AAC audio.
    session.frozen_presentation = Some(FrozenHlsPresentation::new(
        source(),
        context(
            "hvc1,mp4a.40.2",
            Some(FrozenHlsCodecFacts::audio(None, true, true)),
        ),
        &session.kind,
    ));
    let sent = rolling_status_sent_stream("rolling-encode", session).await;
    assert_vod_shape(&sent, "rolling-encode");
    assert_eq!(
        sent,
        serde_json::json!({
            "session": {"kind": "hls", "id": "rolling-encode"},
            "packaging": planned("hls".into()),
            "video": {
                "action": planned("encode".into()),
                "codec": planned("hevc".into()),
                "width": planned(1920.into()),
                "height": planned(1080.into()),
                "dynamic_range": planned("hdr10".into()),
            },
            "audio": {
                "action": planned("encode".into()),
                "source_index": planned(1.into()),
                "codec": planned("aac".into()),
                "language": planned("eng".into()),
            },
        }),
        "the plan the session recorded, and no bitrate, profile, frame rate or \
         container it did not record"
    );

    // An SDR rung is H.264; a typed delivery names its own encode.
    let dir = crate::test_tempdir().expect("session dir");
    let mut session = test_session(dir.path().to_path_buf());
    session.kind = SessionKind::Transcode { height: 720 };
    session.grade = OutputGrade::Sdr;
    session.source_audio_index = Some(0);
    session.audio_delivery = Some(AudioDelivery {
        action: AudioAction::Encode {
            codec: "aac".into(),
            channels: 2,
            layout: None,
            bitrate_kbps: 192,
            sample_rate: 48_000,
        },
        downmix: None,
        reason: "test".into(),
        source_index: None,
    });
    session.frozen_presentation = Some(FrozenHlsPresentation::new(
        source(),
        context("avc1.640028,mp4a.40.2", None),
        &session.kind,
    ));
    let sent = rolling_status_sent_stream("rolling-sdr", session).await;
    assert_vod_shape(&sent, "rolling-sdr");
    assert_eq!(sent["video"]["codec"], planned("h264".into()));
    assert_eq!(sent["video"]["width"], planned(1280.into()));
    assert_eq!(sent["video"]["height"], planned(720.into()));
    assert_eq!(sent["video"]["dynamic_range"], planned("sdr".into()));
    assert_eq!(
        sent["audio"],
        serde_json::json!({
            "action": planned("encode".into()),
            "source_index": planned(0.into()),
            "codec": planned("aac".into()),
            "channels": planned(2.into()),
            "bitrate_bps": planned(192_000.into()),
            "language": planned("fre".into()),
        })
    );

    // Without a typed delivery or recorded legacy AAC, the audio is unknown.
    let dir = crate::test_tempdir().expect("session dir");
    let mut session = test_session(dir.path().to_path_buf());
    session.kind = SessionKind::Transcode { height: 720 };
    session.frozen_presentation = Some(FrozenHlsPresentation::new(
        source(),
        context("avc1,mp4a.40.2", None),
        &session.kind,
    ));
    let sent = rolling_status_sent_stream("rolling-unknown-audio", session).await;
    assert!(sent.get("audio").is_none(), "{sent}");
}

#[tokio::test]
async fn rolling_status_describes_a_copy_and_the_signalling_it_changes() {
    let copy = |preserve_dolby_vision, convert_dolby_vision, aac| SessionKind::Copy {
        aac,
        preserve_dolby_vision,
        convert_dolby_vision,
        dual_layer_as_copied: false,
    };
    // (session id, kind, typed audio delivery, expected video, expected audio)
    for (id, kind, delivery, video, audio) in [
        (
            "rolling-copy-stripped",
            copy(false, false, false),
            None,
            serde_json::json!({
                "action": planned("copy".into()),
                "dynamic_range": planned("hdr10".into()),
            }),
            serde_json::json!({
                "action": planned("copy".into()),
                "source_index": planned(1.into()),
                "language": planned("eng".into()),
            }),
        ),
        (
            "rolling-copy-converted",
            copy(true, true, true),
            None,
            serde_json::json!({
                "action": planned("copy".into()),
                "dynamic_range": planned("dolby_vision".into()),
                "dolby_vision_profile": planned(8.into()),
            }),
            serde_json::json!({
                "action": planned("encode".into()),
                "source_index": planned(1.into()),
                "codec": planned("aac".into()),
                "language": planned("eng".into()),
            }),
        ),
        (
            "rolling-copy-typed-audio",
            // Profile 7 kept as copied for a client that composes it.
            SessionKind::Copy {
                aac: false,
                preserve_dolby_vision: true,
                convert_dolby_vision: false,
                dual_layer_as_copied: true,
            },
            Some(AudioDelivery {
                action: AudioAction::Copy {
                    codec: "ac3".into(),
                    channels: 6,
                },
                downmix: None,
                reason: "test".into(),
                source_index: None,
            }),
            serde_json::json!({
                "action": planned("copy".into()),
                "dynamic_range": planned("dolby_vision".into()),
                "dolby_vision_profile": planned(7.into()),
            }),
            serde_json::json!({
                "action": planned("copy".into()),
                "source_index": planned(1.into()),
                "language": planned("eng".into()),
            }),
        ),
    ] {
        let dir = crate::test_tempdir().expect("session dir");
        let mut session = test_session(dir.path().to_path_buf());
        session.kind = kind;
        session.audio_delivery = delivery;
        session.source_audio_index = Some(1);
        session.frozen_presentation = Some(FrozenHlsPresentation::new(
            source(),
            context("dvh1.07.09,ac-3", None),
            &session.kind,
        ));
        let sent = rolling_status_sent_stream(id, session).await;
        assert_vod_shape(&sent, id);
        assert_eq!(
            sent,
            serde_json::json!({
                "session": {"kind": "hls", "id": id},
                "packaging": planned("hls".into()),
                "container": planned("fmp4".into()),
                "video": video,
                "audio": audio,
            }),
            "{id}"
        );
    }
}

#[tokio::test]
async fn rolling_status_before_its_plan_exists_carries_no_description() {
    let dir = crate::test_tempdir().expect("session dir");
    let session = test_session(dir.path().to_path_buf());
    assert!(
        session.frozen_presentation.is_none(),
        "the bare fixture records no plan"
    );
    assert_eq!(
        rolling_status_sent_stream("rolling-unplanned", session).await,
        serde_json::Value::Null,
        "no plan, no description: nothing is guessed from the request or the row"
    );
}
