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
        film_zero_seconds: 0,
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

/// A copy session as `start` builds it: the served copy flags
/// (`served_copy_options`, except a fresh segmenting copy keeps a requested
/// conversion), CODECS from `copied_hls_codecs` and the audio delivery, the
/// codec facts the copy path freezes, and the producer's resolved soundtrack.
fn copy_session(
    dir: &std::path::Path,
    asked: CopySessionOptions,
    delivery: Option<AudioDelivery>,
) -> Session {
    let file = source();
    let served = if asked.convert_dolby_vision {
        asked
    } else {
        served_copy_options(&file, asked)
    };
    let (codecs, supplemental) = copied_hls_codecs(&file, Some(1), served, None);
    let codecs = audio_delivery_hls_codecs(codecs, delivery.as_ref());
    let mut session = test_session(dir.to_path_buf());
    session.kind = SessionKind::Copy {
        aac: served.transcode_audio,
        preserve_dolby_vision: served.preserve_dolby_vision,
        convert_dolby_vision: served.convert_dolby_vision,
        dual_layer_as_copied: served.dual_layer_as_copied,
    };
    session.grade = OutputGrade::Sdr;
    session.source_audio_index = Some(1);
    session.frozen_presentation = Some(FrozenHlsPresentation::new(
        file.clone(),
        HlsContext {
            codec_facts: Some(FrozenHlsCodecFacts::audio(
                delivery.as_ref(),
                !file.audio_streams.is_empty(),
                served.transcode_audio,
            )),
            supplemental_codecs: supplemental,
            ..context(&codecs, None)
        },
        &session.kind,
    ));
    session.audio_delivery = delivery;
    session
}

fn asked(
    preserve_dolby_vision: bool,
    convert_dolby_vision: bool,
    dual_layer_as_copied: bool,
    transcode_audio: bool,
) -> CopySessionOptions {
    CopySessionOptions {
        transcode_audio,
        preserve_dolby_vision,
        convert_dolby_vision,
        dual_layer_as_copied,
        hdr10plus_generated: false,
    }
}

#[tokio::test]
async fn rolling_status_describes_a_copy_and_the_signalling_it_changes() {
    let copied_english = serde_json::json!({
        "action": planned("copy".into()),
        "source_index": planned(1.into()),
        "language": planned("eng".into()),
    });
    // (session id, what the request asked, typed delivery, video, audio)
    for (id, request, delivery, video, audio) in [
        (
            "rolling-copy-stripped",
            asked(false, false, false, false),
            None,
            serde_json::json!({
                "action": planned("copy".into()),
                "dynamic_range": planned("hdr10".into()),
            }),
            copied_english.clone(),
        ),
        (
            // A dual-layer source a copy may not hand over is narrowed to
            // its HDR10 base: the served flags, not the request, decide.
            "rolling-copy-narrowed",
            asked(true, false, false, false),
            None,
            serde_json::json!({
                "action": planned("copy".into()),
                "dynamic_range": planned("hdr10".into()),
            }),
            copied_english.clone(),
        ),
        (
            "rolling-copy-converted-aac",
            asked(true, true, false, true),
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
            "rolling-copy-dual-layer-typed-audio",
            asked(true, false, true, false),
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
            copied_english.clone(),
        ),
    ] {
        let dir = crate::test_tempdir().expect("session dir");
        let session = copy_session(dir.path(), request, delivery);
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

/// An encode whose contract normalizes the picture (an anamorphic source to
/// square pixels): width, height and CODECS come from the resolved plan,
/// exactly as `start` freezes them.
#[tokio::test]
async fn rolling_status_reads_a_normalized_encode_from_its_contract() {
    use plurx_core::transcode::*;
    let mut file = source();
    file.width = Some(1440);
    file.height = Some(1080);
    file.video_codec = Some("h264".to_owned());
    file.hdr = None;
    file.hdr_format = None;
    file.dolby_vision = Default::default();
    let facts = DecodeFacts::from_ffprobe_json(
        &serde_json::json!({"streams":[{
            "index":0,"codec_type":"video","codec_name":"h264","profile":"High",
            "width":1440,"height":1080,"sample_aspect_ratio":"4:3","pix_fmt":"yuv420p",
            "avg_frame_rate":"30/1","r_frame_rate":"30/1","color_transfer":"bt709"
        }]}),
        DecodeSourceIdentity::from_sha256("a".repeat(64)).expect("fixture identity"),
    )
    .expect("bound fixture facts");
    let caps = DecodeCapabilities::new(
        DecodeCapabilitySnapshotIdentity::new(
            "f".repeat(64),
            "fixture".to_owned(),
            Some("e".repeat(64)),
        )
        .expect("fixture build"),
        vec![],
        vec![SoftwareDecoder {
            codec: "h264".to_owned(),
            implementation: Some("h264".to_owned()),
        }],
    )
    .expect("fixture inventory");
    let options = TranscodeOptions {
        auto_quality_rate_profile: None,
        normalized_geometry: false,
        target_height: 1080,
        ..Default::default()
    };
    let request = TranscodeRequest::new(
        Encoder::Software,
        TranscodeMediaOptions::from_options(&file, &options),
    )
    .with_normalized_geometry();
    let plan = resolve_transcode(
        &request,
        &facts,
        &caps,
        &DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, None),
        &AttemptRestrictions::none(),
    )
    .expect("normalized fixture plan");
    assert!(plan.output_contract().normalized_geometry().is_some());

    let dir = crate::test_tempdir().expect("session dir");
    let mut session = test_session(dir.path().to_path_buf());
    session.kind = SessionKind::Transcode { height: 1080 };
    session.grade = OutputGrade::Sdr;
    session.source_audio_index = Some(1);
    let codecs = audio_delivery_hls_codecs(transcoded_hls_codecs_for_plan(&plan), None);
    session.frozen_presentation = Some(FrozenHlsPresentation::from_contract(
        file,
        context(&codecs, Some(FrozenHlsCodecFacts::encoded(&plan))),
        &session.kind,
        Some(plan.output_contract()),
    ));
    let sent = rolling_status_sent_stream("rolling-normalized", session).await;
    assert_vod_shape(&sent, "rolling-normalized");
    assert_eq!(
        sent["video"],
        serde_json::json!({
            "action": planned("encode".into()),
            "codec": planned("h264".into()),
            "width": planned(plan.output_contract().effective_width().expect("width").into()),
            "height": planned(plan.output_contract().effective_height().expect("height").into()),
            "dynamic_range": planned("sdr".into()),
        }),
        "the contract's square-pixel raster, not the 1440-wide source"
    );
    assert_eq!(sent["video"]["width"], planned(1920.into()));
    assert_eq!(
        sent["audio"],
        serde_json::json!({
            "action": planned("encode".into()),
            "source_index": planned(1.into()),
            "codec": planned("aac".into()),
            "language": planned("eng".into()),
        }),
        "the encoded plan's frozen facts record the legacy AAC encode"
    );
}

/// A retained or cached generation resolves no soundtrack of its own
/// (`source_audio_index: None`): the description names the encode, not a
/// track it cannot vouch for.
#[tokio::test]
async fn rolling_status_without_a_resolved_soundtrack_names_no_track() {
    let dir = crate::test_tempdir().expect("session dir");
    let mut session = test_session(dir.path().to_path_buf());
    session.backing = RollingBacking::Cached {
        directory: dir.path().to_path_buf(),
        manifest: None,
        location: None,
        _reader: None,
    };
    session.kind = SessionKind::Transcode { height: 1080 };
    session.grade = OutputGrade::Hdr10;
    session.source_audio_index = None;
    session.frozen_presentation = Some(FrozenHlsPresentation::new(
        source(),
        context(
            "hvc1,mp4a.40.2",
            Some(FrozenHlsCodecFacts::audio(None, true, true)),
        ),
        &session.kind,
    ));
    let sent = rolling_status_sent_stream("rolling-retained", session).await;
    assert_vod_shape(&sent, "rolling-retained");
    assert_eq!(
        sent["audio"],
        serde_json::json!({
            "action": planned("encode".into()),
            "codec": planned("aac".into()),
        })
    );
}

#[tokio::test]
async fn rolling_status_sends_no_audio_for_a_silent_source_or_an_audio_free_plan() {
    // A source with no soundtrack.
    let dir = crate::test_tempdir().expect("session dir");
    let mut silent = source();
    silent.audio_streams.clear();
    let mut session = test_session(dir.path().to_path_buf());
    session.kind = SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    session.frozen_presentation = Some(FrozenHlsPresentation::new(
        silent,
        context("hvc1", Some(FrozenHlsCodecFacts::audio(None, false, false))),
        &session.kind,
    ));
    let sent = rolling_status_sent_stream("rolling-silent", session).await;
    assert_vod_shape(&sent, "rolling-silent");
    assert!(sent.get("audio").is_none(), "{sent}");
    assert!(sent.get("video").is_some(), "{sent}");

    // A typed delivery that sends no audio.
    let dir = crate::test_tempdir().expect("session dir");
    let none = AudioDelivery {
        action: AudioAction::None,
        downmix: None,
        reason: "test".into(),
        source_index: None,
    };
    let mut session = test_session(dir.path().to_path_buf());
    session.kind = SessionKind::Transcode { height: 720 };
    session.source_audio_index = Some(1);
    session.frozen_presentation = Some(FrozenHlsPresentation::new(
        source(),
        context(
            "avc1",
            Some(FrozenHlsCodecFacts::audio(Some(&none), true, true)),
        ),
        &session.kind,
    ));
    session.audio_delivery = Some(none);
    let sent = rolling_status_sent_stream("rolling-audio-none", session).await;
    assert_vod_shape(&sent, "rolling-audio-none");
    assert!(sent.get("audio").is_none(), "{sent}");
}

/// Only the status answer carries the description: the activity listing
/// builds the same `SessionInfo` and leaves the key out.
#[tokio::test]
async fn the_activity_listing_carries_no_sent_stream() {
    use plurx_core::store::SqliteStore;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let work = crate::test_tempdir().expect("work");
    let mgr = TranscodeManager::new(
        Arc::clone(&store),
        work.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let dir = crate::test_tempdir().expect("session dir");
    let mut session = test_session(dir.path().to_path_buf());
    session.frozen_presentation = Some(FrozenHlsPresentation::new(
        source(),
        context("avc1,mp4a.40.2", None),
        &session.kind,
    ));
    mgr.register_session_for_test("rolling-listed", Arc::new(session))
        .await;
    let listed = mgr
        .delivery_details_bounded(&["rolling-listed".to_owned()], 1)
        .await;
    assert_eq!(listed.len(), 1);
    let json = serde_json::to_value(&listed[0].0).expect("serialize listing row");
    assert_eq!(json["id"], "rolling-listed");
    assert!(json.get("sent_stream").is_none(), "{json}");
    let overlay = mgr
        .session_status("rolling-listed")
        .await
        .expect("overlay status");
    assert!(overlay.sent_stream.is_none());
    // The status answer for the same session does carry it.
    let status = mgr
        .hls_session_status("rolling-listed")
        .await
        .expect("status");
    let json = serde_json::to_value(&status).expect("serialize status");
    assert!(json.get("sent_stream").is_some(), "{json}");
}

/// The session's CODECS and its `sent_stream` name one codec family for the
/// whole session; a one-step retry whose plan would encode another family is
/// refused like a changed height or track.
#[tokio::test]
async fn a_retry_that_would_change_the_output_codec_is_refused() {
    use plurx_core::store::SqliteStore;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file(&store).await;
    let file = store.get_file(file_id).await.expect("get").expect("file");
    let (mgr, _work, _cache) = cached_manager(&store);
    let dir = crate::test_tempdir().expect("session dir");
    let mut opts = mgr.options_for_tone_map(
        Encoder::VideoToolbox,
        &file,
        720,
        0.0,
        None,
        None,
        None,
        ToneMap::Zscale,
        OutputGrade::Sdr,
    );
    opts.pipeline = Pipeline::Cpu;
    let build = |incumbent_codec: String| {
        let mgr = &mgr;
        let file = &file;
        let opts = &opts;
        let dir = dir.path().to_path_buf();
        async move {
            let prepared = PrepublicationTranscodeRetry::prepare(
                file,
                opts,
                Encoder::VideoToolbox,
                EffectiveRateControl::Vbr,
            )
            .expect("a CPU-pipeline hardware attempt has a software rung");
            let plan = mgr
                .resolve_movie_plan(file, &prepared.opts, prepared.encoder)
                .await
                .expect("the retry plan");
            let retry_codec = plan.output_contract().output_codec().to_owned();
            let built = PrepublicationTranscodeRetry::build(
                file,
                prepared,
                &plan,
                &incumbent_codec,
                Pacing::unpaced(),
                &dir.to_string_lossy(),
                "codec-guard",
                mgr.admissions.software_pool(),
                mgr.software_budget().await,
                mgr.runtime_cache.clone(),
                &mgr.measured_decoders,
                false,
                "one-step-color-safe",
            );
            (retry_codec, built)
        }
    };
    let (retry_codec, same) = build(String::new()).await;
    assert!(same.is_err(), "an empty incumbent codec is not this codec");
    let (_, same) = build(retry_codec.clone()).await;
    assert!(same.is_ok(), "the same family builds: {:?}", same.err());
    let other = if retry_codec == "hevc" {
        "h264"
    } else {
        "hevc"
    };
    let (_, changed) = build(other.to_owned()).await;
    let error = changed.err().expect("a changed codec family is refused");
    assert!(
        error.contains("output codec") && error.contains(other),
        "{error}"
    );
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
